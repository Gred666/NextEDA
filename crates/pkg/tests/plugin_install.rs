//! Installing from a folder, a zip and a git repository: what is refused, and that nothing is
//! left half done. The installed result is run by the real host in `install_and_run.rs`.

use nexteda_host::user_plugins::{PluginProblem, Source, load_user_plugins, read_state};
use nexteda_pkg::plugin_install::{Installer, Staged};
use serde_json::{Value, json};
use std::cell::Cell;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;

/// With the data directory in front it is past the old 260 limit of Windows.
const LONG: &str = "资料 说明/很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长目录 带空格/很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长/很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长很长文件.md";

fn manifest(id: &str, files: &[&str]) -> Value {
    json!({
        "schemaVersion": 1, "id": id, "name": format!("{id} 资料"), "description": "公司常用料",
        "version": "1.0.0", "kind": "pack", "license": "MIT", "files": files,
        "permissions": { "filesystem": "none", "network": "none" },
        "signature": { "publisher": "liwei", "status": "unsigned" }
    })
}

/// `(path, content)` of a plugin with one file plus one with a long Chinese path.
fn plugin(id: &str) -> Vec<(String, Vec<u8>)> {
    let text = manifest(id, &["skills/parts.md", LONG]).to_string();
    vec![
        ("nexteda-plugin.json".into(), text.into_bytes()),
        ("skills/parts.md".into(), "# 常用料\n".into()),
        (LONG.into(), "长路径\n".into()),
    ]
}

fn folder(dir: &Path, files: &[(String, Vec<u8>)]) -> PathBuf {
    for (rel, data) in files {
        let path = dir.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
    dir.to_path_buf()
}

fn zip_file(path: &Path, files: &[(String, Vec<u8>)]) -> PathBuf {
    let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
    for (name, data) in files {
        zip.start_file(name.as_str(), SimpleFileOptions::default())
            .unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
    path.to_path_buf()
}

/// A repository built without `git`; `modes` overrides the file mode of the named entries.
/// Returns the `file://` address and the commit.
fn repository(dir: &Path, files: &[(String, Vec<u8>)], modes: &[(&str, i32)]) -> (String, String) {
    let repo = git2::Repository::init(dir).unwrap();
    let mut index = repo.index().unwrap();
    for (name, data) in files {
        let mode = modes
            .iter()
            .find(|(n, _)| n == name)
            .map_or(0o100644, |m| m.1);
        let entry = git2::IndexEntry {
            ctime: git2::IndexTime::new(0, 0),
            mtime: git2::IndexTime::new(0, 0),
            dev: 0,
            ino: 0,
            mode: mode as u32,
            uid: 0,
            gid: 0,
            file_size: 0,
            id: repo.blob(data).unwrap(),
            flags: 0,
            flags_extended: 0,
            path: name.as_bytes().to_vec(),
        };
        index.add(&entry).unwrap();
    }
    index.write().unwrap();
    let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
    let who = git2::Signature::now("t", "t@example.invalid").unwrap();
    let parents: Vec<git2::Commit> = repo
        .head()
        .ok()
        .map(|h| h.peel_to_commit().unwrap())
        .into_iter()
        .collect();
    let parents: Vec<&git2::Commit> = parents.iter().collect();
    let commit = repo
        .commit(Some("HEAD"), &who, &who, "c", &tree, &parents)
        .unwrap();
    let path = dir.to_string_lossy().replace('\\', "/");
    let url = format!("file:///{}", path.trim_start_matches('/'));
    (url, commit.to_string())
}

fn never() -> bool {
    false
}

fn installer<'a>(data: &'a Path, cancelled: &'a dyn Fn() -> bool) -> Installer<'a> {
    Installer {
        data_dir: data,
        builtins: &[],
        cancelled,
        allow_local_git: true,
        pinned_roots: &[],
        official: &[],
    }
}

fn install(data: &Path, source: &str) -> Result<(), Box<PluginProblem>> {
    let installer = installer(data, &never);
    let staged = installer.stage(source)?;
    let digest = staged.inspected.digest.clone();
    installer.commit(staged, &digest).map(|_| ())
}

fn loaded(data: &Path) -> Vec<String> {
    let (plugins, problems) = load_user_plugins(data, &[], &[]);
    assert!(problems.is_empty(), "{problems:?}");
    plugins.into_iter().map(|p| p.manifest.id).collect()
}

fn entries(dir: &Path) -> usize {
    fs::read_dir(dir).map_or(0, |d| d.count())
}

fn nothing_installed(data: &Path) {
    assert_eq!(
        entries(&data.join("plugins/staging")),
        0,
        "staging left over"
    );
    assert_eq!(
        entries(&data.join("plugins/store")),
        0,
        "something installed"
    );
    assert!(
        read_state(&data.join("plugins"))
            .unwrap()
            .plugins
            .is_empty()
    );
}

#[test]
fn folder_zip_and_repository_install_a_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, data) = (tmp.path(), tmp.path().join("应用 数据"));
    let source = folder(&root.join("我的 插件"), &plugin("a.folder"));
    fs::write(source.join("unlisted.txt"), "not copied").unwrap();
    install(&data, source.to_str().unwrap()).unwrap();

    // Zipped the way Explorer does it: everything inside one folder.
    let wrapped: Vec<_> = plugin("b.zip")
        .into_iter()
        .map(|(n, d)| (format!("包 一/{n}"), d))
        .collect();
    let archive = zip_file(&root.join("插件 包.zip"), &wrapped);
    install(&data, archive.to_str().unwrap()).unwrap();

    // Chinese Windows writes GBK names without the UTF-8 flag.
    let mut files = plugin("d.gbk");
    files[0].1 = manifest("d.gbk", &["skills/parts.md", LONG, "资料.md"])
        .to_string()
        .into_bytes();
    files.push(("WXYZ.md".into(), "gbk".into()));
    let gbk = zip_file(&root.join("gbk.zip"), &files);
    let mut bytes = fs::read(&gbk).unwrap();
    let mut patched = 0;
    for i in 0..bytes.len() - 4 {
        if &bytes[i..i + 4] == b"WXYZ" {
            bytes[i..i + 4].copy_from_slice(&[0xd7, 0xca, 0xc1, 0xcf]);
            patched += 1;
        }
    }
    assert_eq!(patched, 2, "local header and central directory");
    fs::write(&gbk, bytes).unwrap();
    install(&data, gbk.to_str().unwrap()).unwrap();

    let backslashed: Vec<_> = plugin("e.ps")
        .into_iter()
        .map(|(n, d)| (format!("src\\{}", n.replace('/', "\\")), d))
        .collect();
    let ps = zip_file(&root.join("ps.zip"), &backslashed);
    install(&data, ps.to_str().unwrap()).unwrap();

    let (url, first) = repository(&root.join("repo"), &plugin("c.git"), &[]);
    let (_, second) = repository(&root.join("repo"), &[("later.txt".into(), vec![1])], &[]);
    install(&data, &format!("{url}#{first}")).unwrap();

    assert_eq!(
        loaded(&data),
        ["a.folder", "b.zip", "c.git", "d.gbk", "e.ps"]
    );
    let state = read_state(&data.join("plugins")).unwrap();
    for record in state.plugins.values() {
        let dir = data.join("plugins/store").join(&record.dir);
        assert!(dir.join(LONG).as_os_str().len() > 260);
        assert_eq!(fs::read_to_string(dir.join(LONG)).unwrap(), "长路径\n");
        assert!(!dir.join("unlisted.txt").exists());
    }
    match &state.plugins["c.git"].source {
        Source::Git {
            commit, location, ..
        } => {
            assert_eq!(commit, &first);
            assert_ne!(commit, &second);
            assert_eq!(location, &url);
        }
        other => panic!("{other:?}"),
    }
    assert!(
        matches!(&state.plugins["b.zip"].source, Source::Archive { sha256, .. } if sha256.len() == 64)
    );
    assert_eq!(entries(&data.join("plugins/staging")), 0);

    // Changing what it was installed from changes nothing that is installed.
    fs::write(source.join("skills/parts.md"), "changed").unwrap();
    assert_eq!(loaded(&data).len(), 5);
    // Without `#` the default branch is taken.
    install(&data, &url).unwrap();
    let state = read_state(&data.join("plugins")).unwrap();
    assert!(
        matches!(&state.plugins["c.git"].source, Source::Git { commit, .. } if commit == &second)
    );
}

#[test]
fn files_the_manifest_does_not_list_are_counted_and_not_copied() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, data) = (tmp.path(), tmp.path().join("data"));
    let mut files = plugin("a.extra");
    files.push(("extra.mjs".into(), "process.exit(1)".into()));
    files.push(("sub/more.txt".into(), "x".into()));
    let source = folder(&root.join("src"), &files);
    fs::create_dir_all(source.join(".git")).unwrap();
    fs::write(source.join(".git/config"), "").unwrap();
    // A zip as macOS makes it, and a repository.
    let mut mac = files.clone();
    mac.push(("__MACOSX/._extra.mjs".into(), vec![0]));
    mac.push((".DS_Store".into(), vec![0]));
    let archive = zip_file(&root.join("mac.zip"), &mac);
    let (url, _) = repository(&root.join("repo"), &files, &[]);
    for from in [
        source.to_str().unwrap(),
        archive.to_str().unwrap(),
        url.as_str(),
    ] {
        let installer = installer(&data, &never);
        let staged = installer.stage(from).unwrap();
        assert_eq!(staged.unused_files, 2, "{from}");
        let digest = staged.inspected.digest.clone();
        let record = installer.commit(staged, &digest).unwrap();
        let dir = data.join("plugins/store").join(record.dir);
        assert!(!dir.join("extra.mjs").exists() && !dir.join("sub").exists());
    }
}

#[test]
fn hostile_and_broken_zips_are_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, data) = (tmp.path(), tmp.path().join("data"));
    let refused = |files: &[(String, Vec<u8>)], word: &str| {
        let archive = zip_file(&root.join("bad.zip"), files);
        let problem = install(&data, archive.to_str().unwrap()).expect_err(word);
        assert!(
            problem.message.contains(word) && !problem.fix.is_empty(),
            "{word}: {problem}"
        );
        // The person sees their zip and the file in it, not where the host unpacked it.
        assert!(
            !problem.to_string().contains(root.to_str().unwrap())
                && !problem.to_string().contains("staging"),
            "{problem}"
        );
        nothing_installed(&data);
    };
    let with = |name: &str, data: Vec<u8>| {
        let mut files = plugin("a.zip");
        files.push((name.into(), data));
        files
    };
    for name in [
        "../escape.txt",
        "a/../../escape.txt",
        "/etc/passwd",
        "C:/Windows/x",
        "a\\..\\b",
        "a//b",
        "CON",
        "sub/nul.txt",
        "LPT1.md",
        "dot.",
        "space /x",
        "tab\tname",
        "a:stream",
    ] {
        refused(&with(name, vec![1]), "不安全的路径");
    }
    refused(&with("SKILLS/PARTS.md", vec![1]), "大小写");
    refused(&with("skills", vec![1]), "上级同时是一个文件");
    refused(&[("other.txt".into(), vec![1])], "没有 nexteda-plugin.json");
    let two: Vec<_> = plugin("a.zip")
        .into_iter()
        .flat_map(|(n, d)| [(format!("x/{n}"), d.clone()), (format!("y/{n}"), d)])
        .collect();
    refused(&two, "没有 nexteda-plugin.json");

    // A bomb: 17 MB of zeros packs into a few kilobytes.
    let mut bomb = plugin("a.zip");
    bomb[1].1 = vec![0; (16 << 20) + 1];
    refused(&bomb, "文件太大");
    // The limit names the file; the person also needs to know which package it is in.
    let archive = zip_file(&root.join("bad.zip"), &bomb);
    let problem = install(&data, archive.to_str().unwrap()).unwrap_err();
    assert!(problem.file.starts_with("bad.zip 里的 "), "{problem}");
    // Five files of 14 MB each pass one by one and not together.
    let names: Vec<String> = (0..5).map(|i| format!("big{i}.bin")).collect();
    let listed: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut heavy = vec![(
        "nexteda-plugin.json".to_owned(),
        manifest("a.zip", &listed).to_string().into_bytes(),
    )];
    heavy.extend(names.iter().map(|n| (n.clone(), vec![0; 14 << 20])));
    refused(&heavy, "文件太大");
    let many: Vec<_> = (0..2001).map(|i| (format!("f{i}"), Vec::new())).collect();
    refused(&many, "太多");

    let link = root.join("link.zip");
    let mut zip = zip::ZipWriter::new(File::create(&link).unwrap());
    zip.add_symlink(
        "skills/parts.md",
        "../../secret",
        SimpleFileOptions::default(),
    )
    .unwrap();
    zip.finish().unwrap();
    let problem = install(&data, link.to_str().unwrap()).unwrap_err();
    assert!(problem.message.contains("链接"), "{problem}");
    assert_eq!(problem.file, "link.zip 里的 skills/parts.md");

    let junk = root.join("junk.zip");
    fs::write(&junk, "not a zip").unwrap();
    assert!(install(&data, junk.to_str().unwrap()).is_err());
    assert!(install(&data, root.join("missing.zip").to_str().unwrap()).is_err());
    nothing_installed(&data);
}

#[test]
fn repository_addresses_and_contents_that_are_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, data) = (tmp.path(), tmp.path().join("data"));
    let refused = |source: &str, word: &str| {
        let problem = install(&data, source).expect_err(word);
        assert!(problem.to_string().contains(word), "{word}: {problem}");
        nothing_installed(&data);
        problem.to_string()
    };
    for (i, mode) in [0o120000, 0o160000].into_iter().enumerate() {
        let dir = root.join(format!("repo{i}"));
        let (url, _) = repository(&dir, &plugin("a.git"), &[("skills/parts.md", mode)]);
        refused(&url, "链接或子模块");
    }
    let (url, _) = repository(&root.join("repo"), &plugin("a.git"), &[]);
    refused(&format!("{url}#no-such-branch"), "仓库里没有");
    refused(&format!("{url}#{}", "0".repeat(40)), "仓库里没有");

    // Without the test switch only https is taken, and a password is not echoed back.
    let strict = Installer {
        allow_local_git: false,
        pinned_roots: &[],
        official: &[],
        ..installer(&data, &never)
    };
    for address in [
        url.as_str(),
        "http://example.invalid/r",
        "git@example.invalid:r.git",
        "ssh://h/r",
    ] {
        let problem = strict.stage(address).unwrap_err();
        assert!(problem.message.contains("https"), "{address}: {problem}");
    }
    let problem = strict
        .stage("https://me:hunter2@example.invalid/r.git")
        .unwrap_err();
    assert!(!problem.to_string().contains("hunter2"), "{problem}");
    assert!(problem.message.contains("密码"), "{problem}");
    // Windows signs in to these with the user's login, whatever we tell it.
    for host in [
        "localhost",
        "LocalHost.:8443",
        "loopback",
        "127.0.0.1:8443",
        "[::1]",
        "[0:0:0:0:0:0:0:1]:8443",
        "[::ffff:127.0.0.1]",
        "0.0.0.0",
        "127.1",
        "2130706433",
        "0x7f.0.0.1",
        "plugins.localhost",
    ] {
        for rest in ["/r.git", "?r", ""] {
            let problem = strict
                .stage(&format!("https://{host}{rest}#main"))
                .unwrap_err();
            assert!(problem.message.contains("本机"), "{host}{rest}: {problem}");
        }
    }
    // Both reach localhost.
    for host in ["%6cocalhost", "\u{ff4c}ocalhost"] {
        let problem = strict.stage(&format!("https://{host}/r.git")).unwrap_err();
        assert!(problem.message.contains("主机名"), "{host}: {problem}");
    }
    nothing_installed(&data);
}

#[test]
fn a_commit_needs_the_approved_digest_and_can_be_cancelled() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, data) = (tmp.path(), tmp.path().join("data"));
    let source = folder(&root.join("src"), &plugin("a.one"));
    let source = source.to_str().unwrap();
    let plain = installer(&data, &never);

    // Declined: dropping what was staged leaves nothing.
    drop(plain.stage(source).unwrap());
    nothing_installed(&data);

    let staged = plain.stage(source).unwrap();
    let problem = plain.commit(staged, &"0".repeat(64)).unwrap_err();
    assert!(problem.message.contains("同意的不一样"), "{problem}");
    nothing_installed(&data);

    // Cancelled while copying, and again just before the record is written.
    for allowed in [0, 2] {
        let calls = Cell::new(0);
        let cancel = move || {
            calls.set(calls.get() + 1);
            calls.get() > allowed
        };
        let problem = installer(&data, &cancel).stage(source).unwrap_err();
        assert!(problem.message.contains("取消"), "{problem}");
        nothing_installed(&data);
    }
    let staged = plain.stage(source).unwrap();
    let digest = staged.inspected.digest.clone();
    let problem = installer(&data, &|| true)
        .commit(staged, &digest)
        .unwrap_err();
    assert!(problem.message.contains("取消"), "{problem}");
    nothing_installed(&data);
}

#[test]
fn a_record_that_cannot_be_written_leaves_nothing_behind() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, data) = (tmp.path(), tmp.path().join("data"));
    let source = folder(&root.join("src"), &plugin("a.one"));
    let source = source.to_str().unwrap();
    // A file where the store directory belongs.
    fs::create_dir_all(data.join("plugins")).unwrap();
    fs::write(data.join("plugins/store"), "").unwrap();
    let problem = install(&data, source).unwrap_err();
    assert!(problem.message.contains("写不进"), "{problem}");
    fs::remove_file(data.join("plugins/store")).unwrap();
    nothing_installed(&data);

    // The record itself is read-only: the copy already in the store is taken out again.
    install(&data, source).unwrap();
    let state = data.join("plugins/state.json");
    let mut permissions = fs::metadata(&state).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&state, permissions.clone()).unwrap();
    let other = folder(&root.join("two"), &plugin("b.two"));
    let result = install(&data, other.to_str().unwrap());
    let stored = entries(&data.join("plugins/store"));
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    fs::set_permissions(&state, permissions).unwrap();
    // Renaming over a read-only file fails on Windows; elsewhere the directory decides.
    if cfg!(windows) {
        assert!(result.unwrap_err().message.contains("写不进"));
        assert_eq!(stored, 1);
        assert_eq!(loaded(&data), ["a.one"]);
    }
}

#[test]
fn updating_reinstalling_and_installing_two_at_once() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, data) = (tmp.path(), tmp.path().join("data"));
    let source = folder(&root.join("src"), &plugin("a.one"));
    let path = source.to_str().unwrap();
    install(&data, path).unwrap();
    let first = read_state(&data.join("plugins")).unwrap().plugins["a.one"].clone();
    install(&data, path).unwrap();
    assert_eq!(entries(&data.join("plugins/store")), 1);

    // An update names what it replaces; the old copy stays until the next install.
    fs::write(source.join("skills/parts.md"), "v2").unwrap();
    let plain = installer(&data, &never);
    let staged = plain.stage(path).unwrap();
    assert_eq!(staged.replaces.as_ref().unwrap().digest, first.digest);
    let digest = staged.inspected.digest.clone();
    let stale: Staged = plain.stage(path).unwrap();
    plain.commit(staged, &digest).unwrap();
    assert_eq!(entries(&data.join("plugins/store")), 2);
    // Staged against the same old version, same content: nothing new to agree to.
    plain.commit(stale, &digest).unwrap();

    // Staged against a version that has since been replaced by something else.
    fs::write(source.join("skills/parts.md"), "v3").unwrap();
    let v3 = plain.stage(path).unwrap();
    fs::write(source.join("skills/parts.md"), "v4").unwrap();
    install(&data, path).unwrap();
    let digest = v3.inspected.digest.clone();
    let problem = plain.commit(v3, &digest).unwrap_err();
    assert!(problem.message.contains("别处被改过"), "{problem}");

    // Two installs at once, several times: neither record is lost.
    for round in 0..5 {
        let handles: Vec<_> = ["x", "y"]
            .into_iter()
            .map(|side| {
                let id = format!("{side}.r{round}");
                let source = folder(&root.join(&id), &plugin(&id));
                let data = data.clone();
                std::thread::spawn(move || install(&data, source.to_str().unwrap()))
            })
            .collect();
        for handle in handles {
            handle.join().unwrap().unwrap();
        }
    }
    assert_eq!(loaded(&data).len(), 11);
    assert_eq!(
        entries(&data.join("plugins/store")),
        11,
        "old copies are swept"
    );

    // Same name as one installed meanwhile: refused under the lock, not only when staging.
    let one = folder(&root.join("n1"), &plugin("n.one"));
    let mut files = plugin("n.two");
    files[0].1 = String::from_utf8(files[0].1.clone())
        .unwrap()
        .replace("n.two 资料", "n.one 资料")
        .into_bytes();
    let two = folder(&root.join("n2"), &files);
    let staged = plain.stage(two.to_str().unwrap()).unwrap();
    install(&data, one.to_str().unwrap()).unwrap();
    let digest = staged.inspected.digest.clone();
    let problem = plain.commit(staged, &digest).unwrap_err();
    assert!(problem.message.contains("一样"), "{problem}");
}

#[test]
fn switching_and_removing_touch_only_what_was_installed() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, data) = (tmp.path(), tmp.path().join("data"));
    let source = folder(&root.join("src"), &plugin("a.one"));
    install(&data, source.to_str().unwrap()).unwrap();
    fs::create_dir_all(root.join("victim")).unwrap();
    fs::write(root.join("victim/keep.txt"), "x").unwrap();
    let plain = installer(&data, &never);

    for id in ["nobody", "../../victim", "a.one/../a.one", "C:\\x", ""] {
        assert!(plain.uninstall(id).is_err(), "{id}");
        assert!(plain.set_enabled(id, false).is_err(), "{id}");
    }
    assert!(root.join("victim/keep.txt").exists());

    plain.set_enabled("a.one", false).unwrap();
    assert!(loaded(&data).is_empty());
    // Its name was taken while it was off.
    let mut files = plugin("b.two");
    files[0].1 = String::from_utf8(files[0].1.clone())
        .unwrap()
        .replace("b.two 资料", "a.one 资料")
        .into_bytes();
    let twin = folder(&root.join("twin"), &files);
    install(&data, twin.to_str().unwrap()).unwrap();
    let problem = plain.set_enabled("a.one", true).unwrap_err();
    assert!(problem.message.contains("一样"), "{problem}");
    plain.uninstall("b.two").unwrap();
    plain.set_enabled("a.one", true).unwrap();
    assert_eq!(loaded(&data), ["a.one"]);

    // A record edited to point outside the store removes nothing there.
    let path = data.join("plugins/state.json");
    let mut state: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    state["plugins"]["a.one"]["dir"] = json!("../../../victim");
    fs::write(&path, state.to_string()).unwrap();
    plain.uninstall("a.one").unwrap();
    assert!(root.join("victim/keep.txt").exists());
    assert!(
        read_state(&data.join("plugins"))
            .unwrap()
            .plugins
            .is_empty()
    );
}
