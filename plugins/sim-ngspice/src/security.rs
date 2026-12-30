//! What of a netlist and its models ngspice gets. ngspice runs as the user, a netlist can tell it to
//! start any program and open any file, and a netlist or model may come from anybody. So it gets
//! only what is known to compute: cards, model types and commands on the lists below, written out
//! anew.

use crate::MAX_INPUT_FILE_BYTES;
use crate::netlist::without_comment;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::collections::BTreeSet;
use std::fmt;
use std::fs::File;
use std::io::Read;
use std::ops::Range;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum SecurityErrorKind {
    #[serde(rename = "spice_command_injection")]
    CommandInjection,
    #[serde(rename = "spice_path_traversal")]
    PathTraversal,
    #[serde(rename = "encrypted_vendor_model")]
    EncryptedVendorModel,
}

#[derive(Debug, Clone)]
pub struct SecurityError {
    pub kind: SecurityErrorKind,
    pub message: String,
}

impl SecurityError {
    pub fn new(kind: SecurityErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Display for SecurityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SecurityError {}

/// Refuses a proprietary, encrypted vendor model (TI PSpice, HSPICE `.prot`, Cadence).
pub fn check_encrypted_content(content: &str, label: &str) -> Result<()> {
    let mut lines = content.lines().zip(1..);
    lines.try_for_each(|(line, no)| check_encrypted_line(line, label, no))
}

fn check_encrypted_line(line: &str, label: &str, no: usize) -> Result<()> {
    let line = line.trim();
    let upper = line.to_ascii_uppercase();
    let marked = ["*BEGIN_ENCRYPT", "$CDNENCSTART", "**ENCRYPTED"];
    if marked.iter().any(|mark| upper.contains(mark))
        || upper == ".PROT"
        || upper.starts_with(".PROT ")
        || upper.starts_with(".PROTECT")
    {
        return Err(SecurityError::new(
            SecurityErrorKind::EncryptedVendorModel,
            format!(
                "encrypted vendor SPICE model marker detected in {label} at line {no}: {line:?}; ngspice cannot decrypt proprietary models (use an unencrypted model or behavioral tier)"
            ),
        )
        .into());
    }
    Ok(())
}

/// A local netlist or model as text, at most 10 MiB. One that is not UTF-8 is read as Latin-1, as
/// older vendor models are.
pub fn read_text(path: &Path) -> Result<String> {
    let mut bytes = Vec::new();
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    file.take(MAX_INPUT_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("read {}", path.display()))?;
    ensure!(
        bytes.len() as u64 <= MAX_INPUT_FILE_BYTES,
        "{} is larger than {MAX_INPUT_FILE_BYTES} bytes",
        path.display()
    );
    Ok(String::from_utf8(bytes)
        .unwrap_or_else(|e| e.into_bytes().into_iter().map(char::from).collect()))
}

/// The files a call names besides its netlist. ngspice never opens them: it gets copies in the run
/// directory of those the netlist uses, wherever it says that they are.
#[derive(Default)]
pub struct Models(Vec<Model>);

struct Model {
    /// The last part of its path, in lower case.
    named: String,
    text: String,
}

/// What ngspice is given: a netlist and the files it uses, by the names it knows them by.
#[derive(Debug, PartialEq)]
pub struct Prepared {
    pub netlist: String,
    pub files: Vec<(String, String)>,
}

/// How a netlist uses a file, and which one of [`Models`] it is.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Use {
    /// It is read as part of the netlist.
    Netlist(usize),
    /// A code model reads numbers from it.
    Data(usize),
}

/// The last part of a path as a netlist from any system writes it.
fn file_name(path: &str) -> String {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    name.to_ascii_lowercase()
}

impl Models {
    pub fn read(paths: &[PathBuf]) -> Result<Self> {
        let mut models = Vec::<Model>::new();
        for path in paths {
            let named = file_name(&path.to_string_lossy());
            ensure!(
                !models.iter().any(|m| m.named == named),
                "two models are called {named}: an .include would not say which one it means"
            );
            let text = read_text(path)?;
            models.push(Model { named, text });
        }
        Ok(Self(models))
    }

    /// Rewrites `netlist`, and what it includes, to what ngspice may have. It is not handed on as
    /// it came, because then this and ngspice would have to agree on every way to write a line.
    pub fn prepare(&self, netlist: &str) -> Result<Prepared> {
        let mut deck = Deck::new(self, "netlist");
        let mut lines = netlist.lines();
        let title = lines.next().unwrap_or_default();
        if title.trim().to_ascii_lowercase().starts_with("*ng_script") {
            return Err(refused(
                "netlist, line 1: '*ng_script' makes a script of it; put the commands between .control and .endc",
            ));
        }
        let plain = |c: &char| c.is_ascii_alphanumeric() || " .,_-".contains(*c);
        let title: String = title.chars().filter(plain).take(80).collect();
        deck.out = format!("* {}\n", title.trim());
        deck.read(lines, 2)?;
        deck.out.push_str(".end\n");
        let netlist = std::mem::take(&mut deck.out);
        let mut uses = deck.uses;
        let mut files = Vec::new();
        while let Some(&used) = uses.get(files.len()) {
            let text = match used {
                Use::Data(at) => self.0[at].text.clone(),
                Use::Netlist(at) => {
                    let mut deck = Deck::new(self, &self.0[at].named);
                    deck.uses = uses;
                    deck.read(self.0[at].text.lines(), 1)?;
                    uses = deck.uses;
                    deck.out
                }
            };
            files.push((self.copy_name(used), text));
        }
        Ok(Prepared { netlist, files })
    }

    /// Whether each of them could be part of a netlist.
    pub fn check(&self) -> Result<()> {
        for model in &self.0 {
            Deck::new(self, &model.named).read(model.text.lines(), 1)?;
        }
        Ok(())
    }

    fn find(&self, target: &str) -> Option<usize> {
        let named = file_name(target);
        self.0.iter().position(|model| model.named == named)
    }

    fn copy_name(&self, used: Use) -> String {
        let (kind, at) = match used {
            Use::Netlist(at) => ("model", at),
            Use::Data(at) => ("data", at),
        };
        let plain = |c: char| match c {
            'a'..='z' | '0'..='9' | '.' | '_' | '-' => c,
            _ => '_',
        };
        let named: String = self.0[at].named.chars().map(plain).collect();
        format!("{kind}_{}_{named}", at + 1)
    }
}

/// What may stand in a netlist apart from devices. `.include`, `.lib`, `.model`, `.options` and
/// `.control` are looked at more closely.
const CARDS: &[&str] = &[
    ".ac", ".csparam", ".dc", ".disto", ".else", ".elseif", ".endif", ".endl", ".ends", ".four",
    ".func", ".global", ".ic", ".if", ".meas", ".measure", ".nodeset", ".noise", ".op", ".param",
    ".params", ".plot", ".print", ".probe", ".pz", ".save", ".sens", ".sp", ".subckt", ".temp",
    ".tf", ".tran", ".width",
];

/// Model types that compute. Not here: those that start a program (`d_process`), load a library
/// (`d_cosim`), open a connection (`ndev`) or need such a library.
const MODEL_TYPES: &[&str] = &[
    // Devices.
    "c",
    "cap",
    "cpl",
    "csw",
    "d",
    "ind",
    "iswitch",
    "l",
    "lpnp",
    "ltra",
    "nhfet",
    "njf",
    "nmf",
    "nmos",
    "npn",
    "phfet",
    "pjf",
    "pmf",
    "pmos",
    "pnp",
    "r",
    "res",
    "sw",
    "txl",
    "urc",
    "vdmos",
    "vdmosn",
    "vdmosp",
    "vswitch",
    // XSPICE, analog.
    "aswitch",
    "climit",
    "cmeter",
    "core",
    "d_dt",
    "delay",
    "divide",
    "gain",
    "hyst",
    "ilimit",
    "int",
    "lcouple",
    "limit",
    "lmeter",
    "memristor",
    "mult",
    "multi_input_pwl",
    "oneshot",
    "potentiometer",
    "pswitch",
    "pwl",
    "pwlts",
    "s_xfer",
    "seegen",
    "sidiode",
    "sine",
    "slew",
    "square",
    "summer",
    "triangle",
    "zener",
    // XSPICE, digital and between the two.
    "adc_bridge",
    "bidi_bridge",
    "d_and",
    "d_buffer",
    "d_dff",
    "d_dlatch",
    "d_fdiv",
    "d_genlut",
    "d_inverter",
    "d_jkff",
    "d_lut",
    "d_nand",
    "d_nor",
    "d_open_c",
    "d_open_e",
    "d_or",
    "d_osc",
    "d_pulldown",
    "d_pullup",
    "d_pwm",
    "d_ram",
    "d_srff",
    "d_srlatch",
    "d_tff",
    "d_to_real",
    "d_tristate",
    "d_xnor",
    "d_xor",
    "dac_bridge",
    "real_delay",
    "real_gain",
    "real_to_v",
];

/// Model types that read numbers from a file, and what the parameter that names it is called.
const FILE_MODELS: &[(&str, &str)] = &[
    ("d_source", "input_file"),
    ("d_state", "state_file"),
    ("filesource", "file"),
    ("table2d", "file"),
    ("table3d", "file"),
    ("xfer", "file"),
];

/// Commands between `.control` and `.endc`. Any other word would be looked for as a script file.
const COMMANDS: &[&str] = &[
    "ac",
    "alter",
    "altermod",
    "alterparam",
    "break",
    "compose",
    "continue",
    "cross",
    "cutout",
    "dc",
    "define",
    "destroy",
    "display",
    "disto",
    "dowhile",
    "echo",
    "else",
    "end",
    "fft",
    "foreach",
    "fourier",
    "goto",
    "if",
    "label",
    "let",
    "linearize",
    "meas",
    "measure",
    "noise",
    "op",
    "pre_set",
    "print",
    "psd",
    "pz",
    "quit",
    "repeat",
    "reset",
    "reshape",
    "resume",
    "run",
    "save",
    "sens",
    "set",
    "setplot",
    "setscale",
    "settype",
    "show",
    "showmod",
    "sp",
    "spec",
    "status",
    "step",
    "stop",
    "tf",
    "tran",
    "undefine",
    "unlet",
    "version",
    "while",
    "wrdata",
    "write",
];

/// What `set` may change: how results are computed and printed.
const VARIABLES: &[&str] = &[
    "appendwrite",
    "controlswait",
    "filetype",
    "fourgridsize",
    "height",
    "interp",
    "nfreqs",
    "ng_nomodcheck",
    "ngbehavior",
    "noaskquit",
    "nobreak",
    "nopage",
    "noprintscale",
    "nostepsizelimit",
    "num_threads",
    "numdgt",
    "polydegree",
    "polysteps",
    "specwindow",
    "specwindoworder",
    "strict_errorhandling",
    "temp",
    "units",
    "width",
    "wr_onspace",
    "wr_singlescale",
    "wr_vecnames",
    "xtrtol",
];

/// What `.options` may change. ngspice also keeps them as variables, some of which hold a card that
/// it adds to the netlist.
const OPTIONS: &[&str] = &[
    "abstol",
    "acct",
    "autostop",
    "badmos3",
    "bypass",
    "chgtol",
    "convabsstep",
    "convlimit",
    "convstep",
    "cshunt",
    "defad",
    "defas",
    "defl",
    "defw",
    "gmin",
    "gminsteps",
    "gshunt",
    "indverbosity",
    "interp",
    "itl1",
    "itl2",
    "itl3",
    "itl4",
    "itl5",
    "itl6",
    "keepopinfo",
    "klu",
    "klu_memgrow_factor",
    "list",
    "maxord",
    "maxwarns",
    "method",
    "minbreak",
    "noacct",
    "node",
    "noinit",
    "nomod",
    "noopac",
    "noopiter",
    "nopage",
    "numdgt",
    "opts",
    "pivrel",
    "pivtol",
    "post",
    "probe",
    "ramptime",
    "reltol",
    "rseries",
    "rshunt",
    "savecurrents",
    "scale",
    "scalm",
    "seed",
    "seedinfo",
    "sparse",
    "srcsteps",
    "temp",
    "tnom",
    "trtol",
    "trytocompact",
    "vntol",
    "warn",
    "width",
    "xmu",
    "xtrtol",
];

/// Parameters that name a file.
const FILE_PARAMS: &[&str] = &["file", "input_file", "state_file"];

fn refused(message: impl Into<String>) -> anyhow::Error {
    SecurityError::new(SecurityErrorKind::CommandInjection, message).into()
}

fn outside(message: impl Into<String>) -> anyhow::Error {
    SecurityError::new(SecurityErrorKind::PathTraversal, message).into()
}

/// One netlist while it is read, and what ngspice gets of it: each device, card and command on a
/// line of its own, without comments. ngspice runs what follows `*#` in one.
struct Deck<'a> {
    models: &'a Models,
    label: &'a str,
    out: String,
    uses: Vec<Use>,
    /// Loop variables of the control block. They hold plain words only.
    words: BTreeSet<String>,
}

impl<'a> Deck<'a> {
    fn new(models: &'a Models, label: &'a str) -> Self {
        Self {
            models,
            label,
            out: String::new(),
            uses: Vec::new(),
            words: BTreeSet::new(),
        }
    }

    fn read<'t>(&mut self, lines: impl Iterator<Item = &'t str>, first: usize) -> Result<()> {
        let text = |line: &str| {
            line.replace(|c: char| c.is_control(), " ")
                .trim()
                .to_owned()
        };
        let mut in_control = false;
        // A card with what continues it, and where it began.
        let mut card: Option<(usize, String)> = None;
        let mut goes_on = false;
        for (line, no) in lines.map(text).zip(first..) {
            check_encrypted_line(&line, self.label, no)?;
            if line.is_empty() || line.starts_with(['*', '#']) || line.starts_with("//") {
                continue;
            }
            if in_control {
                if line.eq_ignore_ascii_case(".endc") {
                    in_control = false;
                    self.put(".endc");
                } else {
                    self.commands(&line)
                        .with_context(|| format!("{}, line {no}", self.label))?;
                }
                continue;
            }
            if line.starts_with(['$', ';']) {
                continue;
            }
            let mut line = without_comment(&line);
            let more = line.strip_prefix('+');
            let joins = more.is_some() || goes_on;
            line = more.unwrap_or(line);
            // The other way to continue a line, from HSPICE.
            let next = line.strip_suffix("\\\\");
            goes_on = next.is_some();
            line = next.unwrap_or(line).trim();
            if joins {
                let Some((_, card)) = &mut card else {
                    return Err(refused(format!(
                        "{}, line {no}: continues no line",
                        self.label
                    )));
                };
                card.push(' ');
                card.push_str(line);
                continue;
            }
            if let Some(whole) = card.replace((no, line.to_owned())) {
                self.card(whole)?;
            }
            if word_of(line).0 == ".control" {
                card = None;
                in_control = true;
                self.put(".control");
                let after = word_of(line).1.trim_start();
                if !after.is_empty() && !after.starts_with('*') {
                    return Err(refused(format!(
                        "{}, line {no}: {after:?} after .control",
                        self.label
                    )));
                }
            }
        }
        if let Some(whole) = card {
            self.card(whole)?;
        }
        ensure!(!in_control, "{}: .control without .endc", self.label);
        Ok(())
    }

    fn put(&mut self, line: &str) {
        self.out.push_str(line);
        self.out.push('\n');
    }

    fn card(&mut self, (no, card): (usize, String)) -> Result<()> {
        self.one_card(&card)
            .with_context(|| format!("{}, line {no}", self.label))
    }

    fn one_card(&mut self, card: &str) -> Result<()> {
        if card.is_empty() {
            return Ok(());
        }
        let (word, rest) = word_of(card);
        let line = match word.as_str() {
            // ngspice adds the end itself; an included file has none.
            ".end" | ".title" => return Ok(()),
            // ngspice goes by the first letters.
            word if word.starts_with(".inc") => {
                let target = tokens(rest).into_iter().next();
                let target = target.map(|t| t.text(rest)).unwrap_or_default();
                format!(".include \"{}\"", self.copy(target, Use::Netlist)?)
            }
            ".lib" => {
                let all = tokens(rest);
                let Some(target) = all.first().map(|t| t.text(rest)) else {
                    return Err(outside(".lib names nothing"));
                };
                match all.get(1) {
                    // Alone it begins a section of a library.
                    None if is_word(target) && !target.contains('.') => {
                        format!(".lib {target}")
                    }
                    None => format!(".lib \"{}\"", self.copy(target, Use::Netlist)?),
                    Some(section) => {
                        let section = section.text(rest);
                        ensure_word(section)?;
                        format!(".lib \"{}\" {section}", self.copy(target, Use::Netlist)?)
                    }
                }
            }
            ".model" => format!(".model{}", self.model(rest)?),
            ".option" | ".options" | ".opt" => {
                let rest = rest.replace(',', " ");
                ensure_settings(&rest.to_ascii_lowercase(), OPTIONS)?;
                format!(".options {}", rest.trim())
            }
            ".print" | ".plot" if rest.contains(['<', '>']) => {
                return Err(refused(format!("{word} may not write to a file")));
            }
            word if CARDS.contains(&word) => format!("{word}{rest}"),
            word if word.starts_with('.') => {
                return Err(refused(format!(
                    "{word} is not one of the cards allowed here"
                )));
            }
            _ if card.starts_with(|c: char| c.is_ascii_alphabetic()) => {
                self.with_files(card, FILE_PARAMS, true)?
            }
            _ => return Err(refused(format!("{card:?} is neither a device nor a card"))),
        };
        if line.contains('\\') {
            return Err(refused("a backslash, which can hide what a line says"));
        }
        self.put(&line);
        Ok(())
    }

    /// The rest of a `.model` card.
    fn model(&mut self, rest: &str) -> Result<String> {
        let all = tokens(rest);
        // A quote does not keep blanks together in a name or type.
        let word = |at: usize| all.get(at).map(|t| t.text(rest).to_ascii_lowercase());
        // `ako:` takes the parameters of another model, before the type.
        let at = 1 + usize::from(word(1).is_some_and(|w| w.starts_with("ako:")));
        let kind = word(at).ok_or_else(|| refused(".model without a type"))?;
        let odd = |t: &Token| t.quoted || t.text(rest).contains('{');
        if all[..=at].iter().any(odd) {
            return Err(refused("a quote or brace in the name or type of a model"));
        }
        if let Some((_, param)) = FILE_MODELS.iter().find(|(name, _)| *name == kind) {
            let copied = self.with_files(rest, &[param], false)?;
            let named = all
                .iter()
                .filter(|t| t.text(rest).eq_ignore_ascii_case(param));
            // ngspice puts the value of a `.param` for braces, which may be the name of this one.
            if rest.contains('{') || named.count() != 1 {
                return Err(outside(format!(
                    "a {kind} model names its file once, as {param}=\"...\", and has no braces"
                )));
            }
            return Ok(copied);
        }
        if !MODEL_TYPES.contains(&kind.as_str()) {
            return Err(refused(format!(
                "model type {kind:?} is not one of those allowed here"
            )));
        }
        Ok(rest.to_owned())
    }

    /// `line` with the files that `params` name replaced by their copies.
    fn with_files(&mut self, line: &str, params: &[&str], after_equals: bool) -> Result<String> {
        let mut out = String::with_capacity(line.len());
        let mut from = 0;
        let mut all = tokens(line).into_iter().peekable();
        while let Some(token) = all.next() {
            let named = |t: &Token, of: &str| params.contains(&&*t.text(of).to_ascii_lowercase());
            if !named(&token, line) {
                // Nor here: one that ngspice sees within the quotes would not be replaced.
                let within = token.text(line);
                if token.quoted && tokens(within).iter().any(|t| named(t, within)) {
                    return Err(refused("the name of a file within quotes"));
                }
                continue;
            }
            let end = all.peek().map_or(line.len(), |next| next.whole.start);
            if after_equals && !line[token.whole.end..end].contains('=') {
                continue;
            }
            let target = all.next();
            let named = target.as_ref().map(|t| t.text(line)).unwrap_or_default();
            let copy = self.copy(named, Use::Data)?;
            let whole = target.map_or(line.len()..line.len(), |t| t.whole);
            out.push_str(&line[from..whole.start]);
            out.push_str(&format!("\"{copy}\""));
            from = whole.end;
        }
        out.push_str(&line[from..]);
        Ok(out)
    }

    /// What the copy of a file that is used as `kind` says is called.
    fn copy(&mut self, target: &str, kind: fn(usize) -> Use) -> Result<String> {
        let Some(at) = self.models.find(target) else {
            return Err(outside(format!(
                "reads {target:?}, which is not one of the given model files; add its path to modelPaths"
            )));
        };
        let used = kind(at);
        if !self.uses.contains(&used) {
            self.uses.push(used);
        }
        Ok(self.models.copy_name(used))
    }

    /// One line of a control block, which may hold several commands.
    fn commands(&mut self, line: &str) -> Result<()> {
        for one in line.split(';') {
            // What follows a `$` alone is a comment.
            let ends = |(at, _): &(usize, &str)| !matches!(one.as_bytes().get(at + 1), Some(c) if !c.is_ascii_whitespace());
            let end = one.match_indices('$').find(ends).map(|(at, _)| at);
            let one = one[..end.unwrap_or(one.len())].trim();
            if !one.is_empty() {
                self.command(one)?;
            }
        }
        Ok(())
    }

    fn command(&mut self, line: &str) -> Result<()> {
        let bad = |c: &char| !(' '..='~').contains(c) || "`\\!^<>{}~".contains(*c);
        if let Some(c) = line.chars().find(bad) {
            return Err(refused(format!(
                "{c:?} in a command: ngspice may start a program, open a file or repeat a command for it; compare with gt, lt, ge, le, ne"
            )));
        }
        if line.matches('"').count() % 2 == 1 || line.matches('\'').count() % 2 == 1 {
            return Err(refused("a quote that does not end"));
        }
        let end = line.find(' ').unwrap_or(line.len());
        let (word, rest) = (line[..end].to_ascii_lowercase(), line[end..].trim());
        if !COMMANDS.contains(&word.as_str()) {
            return Err(refused(format!(
                "command {word:?} is not allowed; use only: {}",
                COMMANDS.join(" ")
            )));
        }
        for (at, _) in rest.match_indices('$') {
            let name = &rest[at + 1..];
            let vector = name.starts_with('&');
            let name = name.trim_start_matches('&');
            let end = name.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'));
            let name = &name[..end.unwrap_or(name.len())];
            // The value of a vector is a number.
            if !(vector && !name.is_empty() || name == "curplot" || self.words.contains(name)) {
                return Err(refused(format!(
                    "${name}: only the variable of a foreach, or a vector as $&name"
                )));
            }
        }
        let mut words = rest.split_ascii_whitespace();
        match word.as_str() {
            "set" | "pre_set" => {
                ensure_settings(rest, VARIABLES)?;
            }
            "foreach" => {
                let name = words.next().unwrap_or_default();
                ensure_word(name)?;
                for value in words.filter(|value| !matches!(*value, "(" | ")")) {
                    ensure_word(value)?;
                }
                self.words.insert(name.to_owned());
            }
            "wrdata" | "write" => {
                let file = words.next();
                if !file.is_some_and(is_word) {
                    return Err(outside(format!(
                        "{word} {:?}: give a plain file name; it goes to the run directory",
                        file.unwrap_or_default()
                    )));
                }
            }
            "alter" | "altermod" | "alterparam" => {
                let part = |c: char| !(c.is_ascii_alphanumeric() || c == '_');
                let mut words = rest.split(part);
                if words.any(|w| FILE_PARAMS.contains(&&*w.to_ascii_lowercase())) {
                    return Err(outside(format!("{word} may not name a file")));
                }
            }
            _ => {}
        }
        self.put(format!("{word} {rest}").trim_end());
        Ok(())
    }
}

/// The first word of a card in lower case, and the rest of it. A path may follow without a space.
fn word_of(card: &str) -> (String, &str) {
    let dot = usize::from(card.starts_with('.'));
    let end = card[dot..].find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'));
    let end = end.map_or(card.len(), |end| dot + end);
    (card[..end].to_ascii_lowercase(), &card[end..])
}

/// Letters, digits and `. _ - +`: nothing that ngspice expands, and no path.
fn is_word(text: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || "._+-".contains(c);
    !text.is_empty() && text != ".." && text.chars().all(plain)
}

fn ensure_word(text: &str) -> Result<()> {
    let number = text.parse::<f64>().is_ok();
    match number || is_word(text) {
        true => Ok(()),
        false => Err(refused(format!("{text:?} is not a plain word or number"))),
    }
}

/// `name` or `name = value`, any number of them, with the names from `allowed`.
fn ensure_settings(text: &str, allowed: &[&str]) -> Result<()> {
    let text = text.replace('=', " = ");
    let mut words = text.split_ascii_whitespace().peekable();
    while let Some(name) = words.next() {
        if !allowed.contains(&name) {
            return Err(refused(format!(
                "setting {name} is not allowed; use only: {}",
                allowed.join(" ")
            )));
        }
        if words.next_if_eq(&"=").is_some() {
            ensure_word(words.next().unwrap_or_default().trim_matches('"'))?;
        }
    }
    Ok(())
}

/// A part of a card as ngspice takes it apart: blanks, `=`, `,` and brackets of any kind but
/// braces lie between.
struct Token {
    /// With its quotes.
    whole: Range<usize>,
    quoted: bool,
}

impl Token {
    fn text<'t>(&self, line: &'t str) -> &'t str {
        let whole = &line[self.whole.clone()];
        match self.quoted {
            true => whole[1..].trim_end_matches(['"', '\'']),
            false => whole,
        }
    }
}

fn tokens(line: &str) -> Vec<Token> {
    let between = |c: char| c.is_whitespace() || matches!(c, '=' | ',' | '(' | ')' | '[' | ']');
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(next) = line[at..].find(|c| !between(c)) {
        let start = at + next;
        let rest = &line[start..];
        let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''));
        let len = match quote {
            Some(quote) => rest[1..].find(quote).map(|end| end + 2),
            None => rest.find(|c| between(c) || matches!(c, '"' | '\'')),
        };
        at = start + len.unwrap_or(rest.len());
        found.push(Token {
            whole: start..at,
            quoted: quote.is_some(),
        });
    }
    found
}
