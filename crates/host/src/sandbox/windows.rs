use super::Claim;
use crate::guard::{Handle, Rules, apply, last, wide};
use crate::workspace::display_path;
use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{
    HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, LocalFree, SetHandleInformation,
    WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::Isolation::{
    CreateAppContainerProfile, DeleteAppContainerProfile, DeriveAppContainerSidFromAppContainerName,
};
use windows_sys::Win32::Security::{
    DeriveCapabilitySidsFromName, FreeSid, GetLengthSid, PSID, SECURITY_CAPABILITIES,
    SID_AND_ATTRIBUTES,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_DELETE_CHILD, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
};
use windows_sys::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
    GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList,
    PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, PROCESS_INFORMATION, STARTF_USESTDHANDLES,
    STARTUPINFOEXW, UpdateProcThreadAttribute, WaitForSingleObject,
};

const READ: u32 = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE;
const CHANGE: u32 = READ | FILE_GENERIC_WRITE | DELETE | FILE_DELETE_CHILD;
/// `PROCESS_CREATION_CHILD_PROCESS_RESTRICTED` and `SE_GROUP_ENABLED`, which windows-sys keeps in
/// a feature of their own.
const NO_CHILD_PROCESS: u32 = 1;
const GROUP_ENABLED: u32 = 4;

/// The identity one plugin process runs under. Windows starts nothing in a container that has no
/// profile (a registry entry and a private temp folder), so one is made for each start and
/// removed when the process has ended.
#[derive(Debug)]
pub struct Container {
    name: String,
    /// Removed after the profile; see [`sweep`].
    claim: Claim,
}

impl Container {
    pub fn create(records: &Path) -> Result<Self> {
        let name = format!("nexteda.{}", crate::runs::new_run_id()?);
        let claim = Claim::take(records, &name)?;
        let label = wide(&name);
        let mut sid = null_mut();
        // SAFETY: NUL-terminated strings, no capabilities, and a place for the pointer.
        let code = unsafe {
            CreateAppContainerProfile(
                label.as_ptr(),
                label.as_ptr(),
                label.as_ptr(),
                null(),
                0,
                &mut sid,
            )
        };
        if !sid.is_null() {
            // SAFETY: allocated by the call above.
            unsafe { FreeSid(sid) };
        }
        ensure!(
            code == 0,
            "这台电脑建不了 Windows 系统容器（{code:#010x}），装来的插件不在容器外运行。Windows 10 及以上的桌面版支持"
        );
        Ok(Self { name, claim })
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        // The process that just ended, or a virus scanner, may still have the folder open.
        for _ in 0..5 {
            if delete(&self.name).is_ok() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        self.claim.left = true;
    }
}

/// Removing one that does not exist succeeds.
fn delete(name: &str) -> std::io::Result<()> {
    // SAFETY: a NUL-terminated name.
    match unsafe { DeleteAppContainerProfile(wide(name).as_ptr()) } {
        0 => Ok(()),
        // An HRESULT made from a system error carries its number in the low half.
        code => Err(std::io::Error::from_raw_os_error(code & 0xffff)),
    }
}

/// Remove the containers of hosts that were ended before they could do it themselves.
pub(crate) fn sweep(records: &Path) -> Result<()> {
    super::abandoned(records, delete)
}

/// Let whoever is started with the returned capability read `dir`, or change it too. The rule is
/// for a name made from the folder, not for a container, so it is written once and stays true;
/// a rule left from before gives nothing to a process started without that name.
pub fn grant(dir: &Path, change: bool) -> Result<String> {
    let (what, mask) = match change {
        true => ("change", CHANGE),
        false => ("read", READ),
    };
    let digest = Sha256::digest(display_path(dir).to_lowercase().as_bytes());
    let hex: String = digest.iter().take(16).map(|b| format!("{b:02x}")).collect();
    let capability = format!("nexteda.{what}.{hex}");
    let sid = sid_text(&capability_sid(&capability)?)?;
    crate::guard::ensure_keeps_rules(dir)?;
    apply(
        dir,
        &Rules::parse(&format!("D:(A;OICI;0x{mask:x};;;{sid})"))?,
    )?;
    Ok(capability)
}

/// The bytes of the SID that stands for a capability name, aligned.
fn capability_sid(name: &str) -> Result<Vec<u32>> {
    let (mut groups, mut group_count) = (null_mut::<PSID>(), 0);
    let (mut sids, mut sid_count) = (null_mut::<PSID>(), 0);
    // SAFETY: a NUL-terminated name and places for two lists and their lengths.
    let ok = unsafe {
        DeriveCapabilitySidsFromName(
            wide(name).as_ptr(),
            &mut groups,
            &mut group_count,
            &mut sids,
            &mut sid_count,
        )
    };
    if ok == 0 {
        return Err(last("derive a capability"));
    }
    let mut copy = Vec::new();
    // SAFETY: lists of the lengths given, each entry and each list allocated for the caller.
    unsafe {
        if sid_count > 0 {
            let size = GetLengthSid(*sids) as usize;
            copy = vec![0u32; size.div_ceil(4)];
            std::ptr::copy_nonoverlapping((*sids).cast::<u8>(), copy.as_mut_ptr().cast(), size);
        }
        for (list, count) in [(groups, group_count), (sids, sid_count)] {
            for i in 0..count as usize {
                LocalFree(*list.add(i));
            }
            LocalFree(list.cast());
        }
    }
    ensure!(!copy.is_empty(), "a capability without a SID");
    Ok(copy)
}

fn sid_text(sid: &[u32]) -> Result<String> {
    let mut text = null_mut();
    // SAFETY: a SID copied whole; Windows allocates a NUL-terminated string.
    if unsafe { ConvertSidToStringSidW(sid.as_ptr().cast_mut().cast(), &mut text) } == 0 {
        return Err(last("write a SID"));
    }
    // SAFETY: the string just allocated, freed once.
    unsafe {
        let length = (0..).take_while(|&i| *text.add(i) != 0).count();
        let owned = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
        LocalFree(text.cast());
        Ok(owned)
    }
}

/// Start `command` in the container `name` with this process's standard streams, environment and
/// folder, wait, and return its exit code. It holds `capabilities` and nothing else, and may not
/// start processes. The host's job already holds this process, so the plugin is in it too.
pub fn launch(name: &str, capabilities: &[&str], command: &[&OsStr]) -> Result<u32> {
    let mut container = null_mut();
    // SAFETY: a NUL-terminated name and a place for the pointer.
    let code =
        unsafe { DeriveAppContainerSidFromAppContainerName(wide(name).as_ptr(), &mut container) };
    ensure!(code == 0, "derive the container's identity: {code:#010x}");
    let sids: Vec<Vec<u32>> = capabilities
        .iter()
        .map(|c| capability_sid(c))
        .collect::<Result<_>>()?;
    let mut held: Vec<SID_AND_ATTRIBUTES> = sids
        .iter()
        .map(|sid| SID_AND_ATTRIBUTES {
            Sid: sid.as_ptr().cast_mut().cast(),
            Attributes: GROUP_ENABLED,
        })
        .collect();
    let mut security = SECURITY_CAPABILITIES {
        AppContainerSid: container,
        Capabilities: held.as_mut_ptr(),
        CapabilityCount: held.len() as u32,
        Reserved: 0,
    };
    let streams: [HANDLE; 3] = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE]
        // SAFETY: asking for this process's own handles.
        .map(|which| unsafe { GetStdHandle(which) });
    // Only these pass to the plugin, whatever else this process was given. A host without a
    // stderr of its own has none to pass on.
    let mut inherited: Vec<HANDLE> = streams
        .into_iter()
        .filter(|h| !h.is_null() && *h != INVALID_HANDLE_VALUE)
        .collect();
    for &handle in &inherited {
        // SAFETY: a handle of this process.
        if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
            return Err(last("pass on a stream"));
        }
    }
    let mut policy = NO_CHILD_PROCESS;
    let attributes = [
        (
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
            (&raw mut security).cast(),
            size_of::<SECURITY_CAPABILITIES>(),
        ),
        (
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
            inherited.as_mut_ptr().cast(),
            size_of_val(inherited.as_slice()),
        ),
        (
            PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY,
            (&raw mut policy).cast(),
            size_of::<u32>(),
        ),
    ];
    let count = attributes.len() as u32;
    let mut size = 0;
    // SAFETY: the first call only reports the size.
    unsafe { InitializeProcThreadAttributeList(null_mut(), count, 0, &mut size) };
    let mut buffer = vec![0u64; size.div_ceil(8)];
    let list = buffer.as_mut_ptr().cast();
    // SAFETY: `buffer` has the size asked for and outlives `list`.
    if unsafe { InitializeProcThreadAttributeList(list, count, 0, &mut size) } == 0 {
        return Err(last("prepare the container"));
    }
    for (which, value, size) in attributes {
        // SAFETY: every value outlives the process creation below.
        let ok = unsafe {
            UpdateProcThreadAttribute(list, 0, which as usize, value, size, null_mut(), null())
        };
        if ok == 0 {
            return Err(last("prepare the container"));
        }
    }
    let mut start = STARTUPINFOEXW::default();
    start.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    start.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    [
        start.StartupInfo.hStdInput,
        start.StartupInfo.hStdOutput,
        start.StartupInfo.hStdError,
    ] = streams;
    start.lpAttributeList = list;
    let mut line = command_line(command);
    let mut made = PROCESS_INFORMATION::default();
    // SAFETY: all pointers are to the live values above; `line` is NUL-terminated and mutable.
    let ok = unsafe {
        CreateProcessW(
            null(),
            line.as_mut_ptr(),
            null(),
            null(),
            1,
            EXTENDED_STARTUPINFO_PRESENT,
            null(),
            null(),
            (&raw const start).cast(),
            &mut made,
        )
    };
    let started = match ok {
        0 => Err(last("start the plugin in its container")),
        _ => Ok((Handle(made.hProcess), Handle(made.hThread))),
    };
    // SAFETY: initialised above and derived above; neither is used again.
    unsafe {
        DeleteProcThreadAttributeList(list);
        FreeSid(container);
    }
    let (process, _thread) = started?;
    let mut code = 0;
    // SAFETY: the process handle just returned.
    unsafe {
        if WaitForSingleObject(process.0, INFINITE) != WAIT_OBJECT_0
            || GetExitCodeProcess(process.0, &mut code) == 0
        {
            bail!("wait for the plugin: {}", std::io::Error::last_os_error());
        }
    }
    Ok(code)
}

/// `nexteda-host sandbox-exec <container> <capabilities, comma-separated> <program> [args]`: the
/// standard library cannot start a process in a container, so the host starts itself to do it.
pub fn exec(arguments: &[&str]) -> Result<u32> {
    let [name, capabilities, command @ ..] = arguments else {
        bail!("usage: nexteda-host sandbox-exec <container> <capabilities> <program> [args]");
    };
    ensure!(!command.is_empty(), "sandbox-exec needs a program");
    let capabilities: Vec<&str> = capabilities.split(',').filter(|c| !c.is_empty()).collect();
    let command: Vec<&OsStr> = command.iter().map(AsRef::as_ref).collect();
    launch(name, &capabilities, &command).with_context(|| format!("container {name}"))
}

/// The quoting the MSVC runtime, and so Node, reads back.
fn command_line(command: &[&OsStr]) -> Vec<u16> {
    let (quote, slash) = (u16::from(b'"'), u16::from(b'\\'));
    let mut line = Vec::new();
    for argument in command {
        if !line.is_empty() {
            line.push(u16::from(b' '));
        }
        line.push(quote);
        let mut slashes = 0;
        for unit in argument.encode_wide() {
            if unit == slash {
                slashes += 1;
            } else {
                if unit == quote {
                    // Double the slashes before a quote and add one for the quote itself.
                    line.extend(std::iter::repeat_n(slash, slashes + 1));
                }
                slashes = 0;
            }
            line.push(unit);
        }
        line.extend(std::iter::repeat_n(slash, slashes));
        line.push(quote);
    }
    line.push(0);
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deleting fails while something is in the folder; that one is removed by the next sweep.
    #[test]
    fn a_container_in_use_when_its_owner_ends_is_removed_later() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let container = super::Container::create(tmp.path())?;
        let local = std::env::var_os("LOCALAPPDATA").unwrap();
        let folder = std::path::Path::new(&local)
            .join("Packages")
            .join(container.name());
        let mut inside = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::piped())
            .current_dir(folder.join("AC"))
            .spawn()?;
        // A program opens its working folder itself as it starts, so until it has printed
        // something the folder may still be free to delete.
        let mut printed = inside.stdout.take().unwrap();
        std::io::Read::read_exact(&mut printed, &mut [0])?;
        drop(container);
        let kept = folder.exists();
        inside.kill()?;
        inside.wait()?;
        super::sweep(tmp.path())?;
        assert!(kept, "nothing was in the way, so this shows nothing");
        assert!(!folder.exists());
        assert_eq!(std::fs::read_dir(tmp.path())?.count(), 1, "only the lock");
        Ok(())
    }

    #[test]
    fn arguments_are_quoted_the_way_programs_read_them_back() {
        // The table in Microsoft's "Parsing C command-line arguments".
        for (argument, quoted) in [
            (r"a b", r#""a b""#),
            (r"C:\工程 一\", r#""C:\工程 一\\""#),
            (r#"a"b"#, r#""a\"b""#),
            (r#"a\\"b"#, r#""a\\\\\"b""#),
            (r"a\\b", r#""a\\b""#),
            ("", r#""""#),
        ] {
            let line = command_line(&[OsStr::new(argument)]);
            assert_eq!(String::from_utf16_lossy(&line[..line.len() - 1]), quoted);
        }
    }
}
