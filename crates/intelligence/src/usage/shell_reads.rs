//! Which `SKILL.md` files a shell command prints. Codex has no skill tool: it
//! loads a skill by reading the file, with a Unix shell, PowerShell or cmd.

/// Commands that print a file into the context.
const READ_COMMANDS: [&str; 11] = [
    "cat",
    "sed",
    "head",
    "tail",
    "nl",
    "bat",
    "less",
    "more",
    "get-content",
    "gc",
    "type",
];

/// Commands that change the directory later paths are relative to.
const CD_COMMANDS: [&str; 5] = ["cd", "chdir", "pushd", "set-location", "sl"];

/// Ways to write the home directory, all read as `~`.
const HOME_VARIABLES: [&str; 4] = ["$HOME", "${HOME}", "$env:USERPROFILE", "%USERPROFILE%"];

/// Shells started by shells beyond this are not looked into.
const MAX_NESTED_SHELLS: usize = 4;

/// The `SKILL.md` paths printed by `script`, run in `workdir`.
pub(super) fn skill_files_in_script(script: &str, workdir: Option<&str>) -> Vec<String> {
    let mut reads = Reads::starting_in(workdir);
    reads.script(script, 0);
    reads.files
}

/// The same for a program given with its arguments.
pub(super) fn skill_files_in_argv(argv: &[&str], workdir: Option<&str>) -> Vec<String> {
    let mut reads = Reads::starting_in(workdir);
    let words: Vec<String> = argv.iter().map(|word| (*word).to_string()).collect();
    reads.step(&words, 0);
    reads.files
}

struct Reads {
    dir: Option<String>,
    files: Vec<String>,
}

impl Reads {
    fn starting_in(workdir: Option<&str>) -> Self {
        Self {
            dir: workdir.map(str::to_string),
            files: Vec::new(),
        }
    }

    fn script(&mut self, script: &str, depth: usize) {
        for step in steps(script) {
            self.step(&step, depth);
        }
    }

    fn step(&mut self, words: &[String], depth: usize) {
        let Some((command, args)) = words.split_first() else {
            return;
        };
        let command = command_name(command);
        if let Some(script) = nested_script(&command, args) {
            if depth < MAX_NESTED_SHELLS {
                let dir = self.dir.clone();
                self.script(&script, depth + 1);
                self.dir = dir;
            }
        } else if CD_COMMANDS.contains(&command.as_str()) {
            self.dir = match args.iter().find(|arg| !is_flag(arg)) {
                Some(dir) => Some(self.resolve(dir)),
                None if args.is_empty() => Some("~".to_string()),
                // `cd -`.
                None => None,
            };
        } else if READ_COMMANDS.contains(&command.as_str()) && !writes(&command, args) {
            let files = args
                .iter()
                // A subshell's `)` can end the last word.
                .map(|arg| arg.trim_end_matches(')'))
                .filter(|arg| arg.ends_with("SKILL.md"));
            let files: Vec<String> = files.map(|file| self.resolve(file)).collect();
            self.files.extend(files);
        }
    }

    /// `path` as seen from the current directory.
    fn resolve(&self, path: &str) -> String {
        let path = with_home(path);
        let drive = path.as_bytes().get(1) == Some(&b':');
        if drive || path.starts_with(['/', '\\', '~', '$', '%']) {
            return path;
        }
        let Some(dir) = &self.dir else {
            return path;
        };
        let separators = ['/', '\\'];
        let separator = if dir.contains('\\') { '\\' } else { '/' };
        let mut resolved = dir.trim_end_matches(separators).to_string();
        for part in path.split(separators) {
            match part {
                "" | "." => {}
                ".." => resolved.truncate(resolved.rfind(separators).unwrap_or(0)),
                part => {
                    resolved.push(separator);
                    resolved.push_str(part);
                }
            }
        }
        resolved
    }
}

/// A flag of `cd`, in either style of shell.
fn is_flag(arg: &str) -> bool {
    arg.starts_with('-') || arg.eq_ignore_ascii_case("/d")
}

fn with_home(path: &str) -> String {
    for variable in HOME_VARIABLES {
        let named = path
            .get(..variable.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(variable));
        if named && path[variable.len()..].starts_with(['/', '\\']) {
            return format!("~{}", &path[variable.len()..]);
        }
    }
    path.to_string()
}

/// `powershell` for `C:\...\PowerShell.exe`.
fn command_name(word: &str) -> String {
    let name = word.trim_start_matches('(');
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let name = name.to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_string()
}

/// The script a shell is given on its command line.
fn nested_script(command: &str, args: &[String]) -> Option<String> {
    let after = |is_script_flag: fn(&str) -> bool| {
        let at = args.iter().position(|arg| is_script_flag(arg))?;
        Some(&args[at + 1..])
    };
    match command {
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" => {
            after(|arg| arg.starts_with('-') && !arg.starts_with("--") && arg.contains('c'))?
                .first()
                .cloned()
        }
        // These take the rest of the line.
        "powershell" | "pwsh" => {
            after(|arg| arg.eq_ignore_ascii_case("-command") || arg.eq_ignore_ascii_case("-c"))
                .map(join)
        }
        "cmd" => after(|arg| arg.eq_ignore_ascii_case("/c")).map(join),
        _ => None,
    }
}

/// One script from its words, where a word with spaces had quotes around it. A
/// single word is the script itself.
fn join(words: &[String]) -> String {
    match words {
        [script] => script.clone(),
        words => words
            .iter()
            .map(|word| match word.contains(char::is_whitespace) {
                true => format!("\"{word}\""),
                false => word.clone(),
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

/// Whether the command changes a file or prints into one: `sed -i` edits, and
/// `cat > SKILL.md` writes.
fn writes(command: &str, args: &[String]) -> bool {
    args.iter().any(|arg| {
        // `2>` only silences errors; splitting on `&` leaves `2>&1` as `2>`.
        (arg.contains('>') && !arg.starts_with("2>"))
            || arg.starts_with("<<")
            || (command == "sed" && (arg.starts_with("-i") || arg.starts_with("--in-place")))
    })
}

/// The commands of a script, each as its words without their quotes.
///
/// A line's end closes an open quote, so that one apostrophe does not hide the
/// commands after it. A backslash is kept unless it escapes a space, a quote or
/// a line's end: Windows paths are full of them.
fn steps(script: &str) -> Vec<Vec<String>> {
    let mut steps = vec![Vec::new()];
    let mut word: Option<String> = None;
    let mut quote: Option<char> = None;
    let mut chars = script.chars().peekable();
    while let Some(c) = chars.next() {
        let next = chars.peek().copied();
        let ends_step = c == '\n' || (quote.is_none() && matches!(c, '|' | ';' | '&'));
        if ends_step || (quote.is_none() && c.is_whitespace()) {
            if let (Some(word), Some(step)) = (word.take(), steps.last_mut()) {
                step.push(word);
            }
            if ends_step {
                quote = None;
                steps.push(Vec::new());
            }
        } else if quote == Some(c) {
            quote = None;
        } else if quote.is_none() && matches!(c, '"' | '\'') {
            quote = Some(c);
            word.get_or_insert_default();
        } else if c == '\\' && quote.is_none() && next == Some('\n') {
            chars.next();
        } else if c == '\\'
            && ((quote.is_none() && next == Some(' ')) || (quote == Some('"') && next == Some('"')))
        {
            word.get_or_insert_default().extend(chars.next());
        } else {
            word.get_or_insert_default().push(c);
        }
    }
    if let (Some(word), Some(step)) = (word, steps.last_mut()) {
        step.push(word);
    }
    steps
}
