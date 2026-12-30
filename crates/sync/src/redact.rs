//! Withholds credentials from command lines, arguments and URLs that are
//! shown to someone: the dashboard, a diff, `doctor`.
//!
//! No list of secret names is complete, so these functions prefer hiding too
//! much. In a command line nothing after the first withheld value is shown,
//! because the split into words loses where a value with spaces, a `$(...)`
//! or a heredoc ends.

use std::ops::Range;

/// Placeholder that replaces a credential.
pub const REDACTED: &str = "[redacted]";

/// Fragments that mark a flag or variable name as carrying a secret.
const SECRET_MARKERS: &[&str] = &[
    "token",
    "key",
    "secret",
    "pass",
    "pwd",
    "auth",
    "credential",
    "bearer",
    "cookie",
    "session",
    "jwt",
    "signature",
    "private",
    "webhook",
    "dsn",
];

/// The same, for fragments that are part of harmless words (`path`, `design`):
/// they count only as a whole word of the name, as in `GH_PAT`.
const SECRET_WORDS: &[&str] = &["pat", "pw", "sig", "otp", "sas", "creds"];

/// How well-known services start their tokens.
const TOKEN_PREFIXES: &[&str] = &[
    "ghp_",
    "gho_",
    "ghs_",
    "ghu_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "sk-",
    "sk_live_",
    "sk_test_",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "AKIA",
    "AIza",
    "eyJ",
];

/// Programs, and the `login` subcommand of others, whose `-p` is a password.
const PASSWORD_IN_P: &[&str] = &[
    "sshpass",
    "mysql",
    "mysqldump",
    "mysqladmin",
    "mariadb",
    "login",
];

fn looks_secret(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    SECRET_MARKERS.iter().any(|m| lower.contains(m))
        || lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| SECRET_WORDS.contains(&word))
}

/// What short flags mean depends on the program they are for.
#[derive(Clone, Copy, Default)]
struct Programs {
    curl: bool,
    password_in_p: bool,
}

impl Programs {
    fn among<'a>(words: impl Iterator<Item = &'a str>) -> Self {
        let mut found = Self::default();
        for word in words {
            // Also the `curl` of `$(curl`, `/usr/bin/curl` and `cd x;curl`.
            let separators = ['/', '\\', '(', '`', '=', ';', '|', '&'];
            let file = word.rsplit(separators).next().unwrap_or(word);
            let name = file.strip_suffix(".exe").unwrap_or(file);
            found.curl |= name == "curl";
            found.password_in_p |= PASSWORD_IN_P.contains(&name);
        }
        found
    }
}

/// Whether the argument after `flag` is a credential.
#[derive(Clone, Copy, PartialEq)]
enum Next {
    Shown,
    Secret,
    /// curl's `user:password`, if it looks like one: other programs use `-u`
    /// for something else.
    MaybeUser,
}

fn after_flag(flag: &str, programs: Programs) -> Next {
    // An auth scheme split from its credential: `Bearer <token>`.
    if flag.eq_ignore_ascii_case("bearer") || flag.eq_ignore_ascii_case("basic") {
        return Next::Secret;
    }
    if !flag.starts_with('-') || flag.contains('=') {
        return Next::Shown;
    }
    if looks_secret(flag)
        || (programs.password_in_p && flag == "-p")
        || (programs.curl && matches!(flag, "-E" | "--cert" | "--proxy-cert" | "-b"))
    {
        return Next::Secret;
    }
    match (is_user_flag(flag), programs.curl) {
        (true, true) => Next::Secret,
        (true, false) => Next::MaybeUser,
        _ => Next::Shown,
    }
}

/// curl has digits and `#`, `:` among its short flags (`-4u`).
fn is_short_cluster(cluster: &str) -> bool {
    cluster
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '#' | ':'))
}

/// `--user`, `--proxy-user`, `-u`, `-U`, or a short-flag cluster ending in
/// one (`-su`).
fn is_user_flag(arg: &str) -> bool {
    match arg.strip_prefix('-') {
        Some(long) if long.starts_with('-') => matches!(long, "-user" | "-proxy-user"),
        Some(cluster) => cluster.ends_with(['u', 'U']) && is_short_cluster(cluster),
        None => false,
    }
}

/// The part of `arg` before a credential attached to its flag:
/// `--user=me:pw`, `-ume:pw`, `-sume:pw`, `-pPASSWORD`.
fn attached_flag(arg: &str, programs: Programs) -> Option<&str> {
    if let Some(long) = ["--user=", "--proxy-user=", "--cert=", "--proxy-cert="]
        .into_iter()
        .find(|flag| arg.starts_with(flag))
    {
        let value = &arg[long.len()..];
        return is_user_value(value, programs).then_some(long);
    }
    if !arg.starts_with('-') || arg.starts_with("--") {
        return None;
    }
    if programs.password_in_p && arg.starts_with("-p") && arg.len() > 2 {
        return Some("-p");
    }
    if programs.curl && arg.len() > 2 {
        if let Some(flag) = ["-E", "-b"].into_iter().find(|flag| arg.starts_with(flag)) {
            return Some(flag);
        }
    }
    let flag = &arg[..=arg.find(['u', 'U'])?];
    let value = &arg[flag.len()..];
    (is_short_cluster(&flag[1..]) && is_user_value(value, programs)).then_some(flag)
}

fn is_user_value(value: &str, programs: Programs) -> bool {
    // `-u` is also a common short form of `--url`; `redact_url` handles those.
    (value.contains(':') || (programs.curl && !value.is_empty())) && !is_web_url(value)
}

fn is_web_url(value: &str) -> bool {
    value.starts_with("http://") || value.starts_with("https://")
}

/// Withholds credentials in an argument list; `command` is the program.
/// Returns one entry for each argument.
///
/// Handles `--flag value`, `--flag=value`, `NAME=value`, headers such as
/// `Authorization: Bearer ...`, curl's user flags, well-known token formats
/// and URLs. A `user:password` is withheld whole: with many services the user
/// is the token (`sk_live_x:`, `ghp_x:x-oauth-basic`).
#[must_use]
pub fn redact_args(command: &str, args: &[String]) -> Vec<String> {
    let programs = Programs::among(std::iter::once(command).chain(args.iter().map(String::as_str)));
    let mut next = after_flag(command, programs);
    args.iter()
        .map(|arg| {
            let withheld = match next {
                Next::Secret => true,
                Next::MaybeUser => arg.contains(':') && !is_web_url(arg),
                Next::Shown => false,
            };
            next = match after_flag(arg, programs) {
                // The flag before took no value, so this one may.
                Next::Shown if withheld && arg.starts_with('-') => Next::Secret,
                own => own,
            };
            if withheld {
                REDACTED.to_string()
            } else {
                redact_arg(arg, programs)
            }
        })
        .collect()
}

fn redact_arg(arg: &str, programs: Programs) -> String {
    // A header, or a script for `sh -c`. Its first secret ends what is shown.
    if arg.contains(char::is_whitespace) {
        return match redact_words(arg) {
            Some((shown, _)) => shown,
            None => arg.to_string(),
        };
    }
    // First, since a password may itself look like `name=value` or a URL.
    if let Some(flag) = attached_flag(arg, programs) {
        return format!("{flag}{REDACTED}");
    }
    if let Some(shown) = redact_after_secret_name(arg).or_else(|| redact_known_token(arg)) {
        return shown;
    }
    // A `=` inside a URL (a query string) does not make it `name=value`.
    if let Some((name, value)) = arg.split_once('=').filter(|(n, _)| !n.contains("://")) {
        if value.contains("://") {
            return format!("{name}={}", redact_url(value));
        }
    }
    if arg.contains("://") {
        return redact_url(arg);
    }
    if holds_user_info(arg) {
        return REDACTED.to_string();
    }
    match random_part(arg) {
        Some(at) => format!("{}{REDACTED}", &arg[..at]),
        None => arg.to_string(),
    }
}

/// Where in `arg` a part starts that reads as generated, not written: a UUID,
/// 16 or more letters and digits with digits in two places, or 32 or more with
/// any digit. This finds a token whatever its name or its service. A name such
/// as `PreToolUseHandlerV2` is not one, and an image digest is not a secret.
fn random_part(arg: &str) -> Option<usize> {
    let mut at = 0;
    for part in arg.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_')) {
        let is_digest = ["sha256:", "sha512:", "sha512-"]
            .iter()
            .any(|name| arg[..at].ends_with(name));
        if !is_digest && (is_uuid(part) || part.split(['-', '_']).any(looks_random)) {
            return Some(at);
        }
        at += part.len();
        at += arg[at..].chars().next().map_or(0, char::len_utf8);
    }
    None
}

fn is_uuid(part: &str) -> bool {
    part.split('-').map(str::len).eq([8, 4, 4, 4, 12])
        && part.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

fn looks_random(part: &str) -> bool {
    let digit_runs = part
        .split(|c: char| !c.is_ascii_digit())
        .filter(|run| !run.is_empty())
        .count();
    (part.len() >= 16 && digit_runs >= 2) || (part.len() >= 32 && digit_runs == 1)
}

/// `arg` with everything after a secret name withheld: `TOKEN=x`,
/// `--env=TOKEN=x`, `X-Api-Key: x`. The first `=` or `:` with such a name
/// before it ends the name, since the secret may hold either.
fn redact_after_secret_name(arg: &str) -> Option<String> {
    for (at, separator) in arg.match_indices(['=', ':']) {
        // The rest is a URL, which `redact_url` handles.
        if arg[at..].starts_with("://") {
            return None;
        }
        if looks_secret(&arg[..at]) {
            let space = if separator == ":" { " " } else { "" };
            return Some(format!("{}{separator}{space}{REDACTED}", &arg[..at]));
        }
    }
    None
}

/// `arg` up to a token recognised by how it starts, under any name or none.
fn redact_known_token(arg: &str) -> Option<String> {
    let at = TOKEN_PREFIXES
        .iter()
        .flat_map(|prefix| arg.match_indices(prefix))
        .filter(|(at, prefix)| {
            let starts_a_word = !arg[..*at].ends_with(|c: char| c.is_ascii_alphanumeric());
            let rest = arg[at + prefix.len()..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
                .count();
            starts_a_word && rest >= 12
        })
        .map(|(at, _)| at)
        .min()?;
    Some(format!("{}{REDACTED}", &arg[..at]))
}

/// `user:password@host` with no scheme in front. Not `git@host:path`, an
/// image digest or an npm alias.
fn holds_user_info(arg: &str) -> bool {
    arg.rsplit_once('@').is_some_and(|(before, after)| {
        before.contains(':') && !after.starts_with("sha256:") && !before.starts_with("npm:")
    })
}

/// Withholds credentials in a shell command line. A line without any comes
/// back unchanged. Otherwise the words up to the first withheld one are
/// shown, without their quotes, and `…` stands for the rest.
#[must_use]
pub fn redact_command_line(command: &str) -> String {
    match redact_words(command) {
        Some((shown, true)) => format!("{shown} …"),
        Some((shown, false)) => shown,
        None => command.to_string(),
    }
}

/// The words of `text` up to its first secret, and whether more followed;
/// `None` when it holds no secret.
fn redact_words(text: &str) -> Option<(String, bool)> {
    let words: Vec<String> = text
        .replace("\\\r\n", "")
        .replace("\\\n", "")
        .split_whitespace()
        .map(|word| word.trim_matches(['\'', '"']).to_string())
        // An escaped space is not a word of its own.
        .filter(|word| word != "\\")
        .collect();
    let mut shown = redact_args("", &words);
    // `"api_key" : "x"`, with the separator in the next word.
    let spaced = words.windows(2).position(|pair| {
        looks_secret(&pair[0]) && matches!(pair[1].chars().next(), Some(':' | '='))
    });
    if let Some(name) = spaced {
        shown[name + 1] = REDACTED.to_string();
    }
    let first = (0..words.len()).find(|&i| shown[i] != words[i])?;
    shown.truncate(first + 1);
    Some((shown.join(" "), first + 1 < words.len()))
}

/// Withholds the credentials of a URL: user info, fragment, the value of
/// every query parameter, and the path from the first part that could be a
/// token (webhook URLs carry theirs there). A URL with none comes back
/// unchanged; one that cannot be taken apart is withheld entirely.
#[must_use]
pub fn redact_url(raw: &str) -> String {
    let Ok(url) = url::Url::parse(raw) else {
        return REDACTED.to_string();
    };
    if url.scheme() == "file" {
        return raw.to_string();
    }
    let host = url.host_str().unwrap_or_default();
    let is_plain_host = |c: char| c.is_ascii_alphanumeric() || ".-_[]:".contains(c);
    // `jdbc:mysql://user:password@host` has no user info a parser would find.
    if url.cannot_be_a_base() || !host.chars().all(is_plain_host) {
        return REDACTED.to_string();
    }
    let parts: Vec<&str> = url.path().split('/').collect();
    let secret_part = parts.iter().position(|part| !is_plain(part));
    let has_user = !url.username().is_empty() || url.password().is_some();
    if !has_user && url.query().is_none() && url.fragment().is_none() && secret_part.is_none() {
        return raw.to_string();
    }
    let mut shown = format!("{}://{host}", url.scheme());
    if let Some(port) = url.port() {
        shown.push_str(&format!(":{port}"));
    }
    match secret_part {
        Some(at) => {
            shown.push_str(&parts[..at].join("/"));
            shown.push('/');
            shown.push_str(REDACTED);
        }
        None => shown.push_str(url.path()),
    }
    if url.query().is_some() {
        let query: Vec<String> = url
            .query_pairs()
            .map(|(name, _)| {
                let name = if is_plain(&name) { &name } else { REDACTED };
                format!("{name}={REDACTED}")
            })
            .collect();
        shown.push('?');
        shown.push_str(&query.join("&"));
    }
    if url.fragment().is_some() {
        shown.push('#');
        shown.push_str(REDACTED);
    }
    shown
}

/// Whether a part of a path reads as a name, not as a token: short, few
/// digits, and no capitals unless it is a short word.
fn is_plain(part: &str) -> bool {
    let digits = part.chars().filter(char::is_ascii_digit).count();
    let capitals = part.chars().any(|c| c.is_ascii_uppercase());
    part.len() <= 32
        && digits <= 3
        && !(capitals && (digits > 0 || part.len() > 16))
        && part
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.~@".contains(c))
}

/// Describes a TOML error by its line number and message. The error's own
/// `Display` prints the offending line, which may hold a secret.
#[must_use]
pub fn describe_toml_error(message: &str, span: Option<Range<usize>>, content: &str) -> String {
    match span.and_then(|span| content.get(..span.start)) {
        Some(before) => format!("line {}: {message}", before.matches('\n').count() + 1),
        None => message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn secrets_in_a_command_line_are_withheld() {
        let slack = "https://hooks.slack.com/services/T012/B034/hunter2hunter2abcdEFGH";
        for command in [
            // Quotes, escapes and spaces.
            "AUTH_HEADER='Authorization: token hunter2' run",
            "tool --auth-header='X-Api-Key: hunter2'",
            "docker run -e \"AUTH_TOKEN=Authorization: token hunter2\" img",
            "docker run -e \"FOO=1 PASSWORD=two hunter2\" img",
            "psql \"host=h password=two hunter2\"",
            "tool --password 'two hunter2'",
            "PASSWORD=two\\ hunter2 run",
            r#"tool --password "a\" hunter2""#,
            r"tool --password 'it'\''s hunter2'",
            r#"tool --password 'a"'"b hunter2""#,
            r#"X="foo PASSWORD='"two' hunter2' run"#,
            r#"X='foo PASSWORD="'two" hunter2" run"#,
            "tool --password $'two hunter2'",
            // Substitution, heredocs, continued lines.
            "AUTH=$(echo -n me:hunter2 | base64) run",
            "AUTH_TOKEN=`echo hunter2` run",
            "cat > .env <<EOF\nAUTH_HEADER=Basic hunter2\nEOF",
            "gh auth login --with-token <<EOF\nhunter2\nEOF",
            "curl -u \\\n  me:hunter2 https://h",
            "tool --token \\\n  hunter2",
            "API_TOK\\\nEN=hunter2 run",
            "API_TOK\\\r\nEN=hunter2 run",
            "X=$(curl -u hunter2 https://h)",
            // Headers.
            "curl -H 'X-Api-Key: hunter2'",
            "curl -H \"Prefix Authorization: token hunter2\" u",
            "curl -H 'X-Foo: Bearer hunter2' h",
            "curl -HAuthorization: hunter2 h",
            "tool --auth X-Api-Key: hunter2",
            "curl -H X-Api-Key:https://a/hunter2",
            // Flags and names.
            "tool --password hunter2key:rest",
            "docker run --env=API_TOKEN=abc:hunter2 img",
            "docker run --env='API_TOKEN=two hunter2' img",
            "DB_PASS=hunter2 run",
            "gpg --passphrase hunter2 x",
            "openssl enc -passin pass:hunter2",
            "sshpass -p hunter2 ssh h",
            "sshpass -phunter2 ssh h",
            "/usr/bin/mysql -phunter2 db",
            "docker login -u me -p hunter2",
            // curl's own flags.
            "curl --anyauth -u me:hunter2 https://h",
            "curl -u 'me two:hunter2' x",
            "curl -u hunter2 https://h",
            "curl -suhunter2 https://h",
            "curl -E c.pem:hunter2 https://h",
            "curl -b sid=hunter2 https://h",
            "curl -x me:hunter2@proxy:80 h",
            // URLs.
            slack,
            "curl -d 'cb=https://x/y&password=hunter2' h",
            "tool jdbc:mysql://u:hunter2@h/db",
            "tool 'jdbc:sqlserver://h:1433;password=hunter2'",
            "curl https://h/cb#access_token=hunter2",
            "curl https://me:hunter2@auth.example.com:8443/x",
            // JSON.
            r#"curl -d '{"api_key" : "hunter2"}' h"#,
            r#"curl -d '{"url":"https://a","token":"hunter2"}' h"#,
            // Known tokens under a harmless name.
            "GH=ghp_hunter2hunter2 run",
            "GH_PAT=hunter2 run",
            "SENTRY_DSN=hunter2 run",
            // Unknown ones, told by how they look.
            "X=hunter2aB3dE5fG7hJ9 run",
            "notify -t hunter2aB3dE5fG7hJ9",
            "notify --to=x-hunter2aB3dE5fG7hJ9_z",
            "notify x/hunter2b9f8e7d6c5b4a",
        ] {
            let shown = redact_command_line(command);
            assert!(!shown.contains("hunter2"), "{command} -> {shown}");
        }
    }

    #[test]
    fn a_command_without_secrets_is_shown_as_it_is() {
        for command in [
            "echo 'hello big world' --port 80",
            "python3 \"$HOME/hooks/check.py\"   --level 2",
            "curl -fsSL https://example.com/v1/install.sh",
            "curl https://h",
            "git clone git@github.com:athola/skrills.git",
            "docker run registry:5000/img@sha256:0123456789abcdef0123456789abcdef",
            "npx npm:foo@1.2.3",
            "sort -u names.txt",
            "docker run -p 8080:80 img",
            "ls disk-usage-of-everything",
            "bash /opt/my-plugin/1.9.20/hooks/PreToolUseHandlerV2.sh",
            "node ~/.claude/plugins/cache/x/a1b2c3d4e5f6/design_path.js",
            "tar xf backup20261226214528.tar",
        ] {
            assert_eq!(redact_command_line(command), command);
        }
    }

    #[test]
    fn a_uuid_is_withheld_and_what_only_resembles_one_is_not() {
        let uuid = "550e8400-e29b-41d4-a716-446655440000";
        assert_eq!(
            redact_command_line(&format!("ping --id={uuid}")),
            "ping --id=[redacted]"
        );
        for plain in ["some-name-that-is-hyphenated", "550e8400-e29b"] {
            assert_eq!(redact_command_line(plain), plain);
        }
    }

    #[test]
    fn a_cut_off_command_says_so() {
        assert_eq!(
            redact_command_line("tool --password 'two words' --delete-all"),
            format!("tool --password {REDACTED} …")
        );
        assert_eq!(
            redact_command_line("tool --password x"),
            format!("tool --password {REDACTED}")
        );
    }

    /// The first separator after a secret name ends the name, whichever it is.
    #[test]
    fn what_follows_a_secret_name_is_withheld_whatever_separates_it() {
        for (arg, shown) in [
            (
                "Authorization: Basic aHVudGVyMg==",
                "Authorization: [redacted]",
            ),
            ("--password=a:b", "--password=[redacted]"),
            ("--env=API_TOKEN=abc:def", "--env=API_TOKEN=[redacted]"),
            ("--header=X-Api-Key: a=b", "--header=X-Api-Key: [redacted]"),
            ("X-Api-Key:https://a/b", "X-Api-Key: [redacted]"),
            ("X-Foo: Bearer abc", "X-Foo: Bearer [redacted]"),
        ] {
            assert_eq!(redact_args("", &strings(&[arg])), [shown], "{arg}");
        }
    }

    #[test]
    fn arguments_after_a_secret_are_still_shown() {
        let args = strings(&[
            "-y",
            "@modelcontextprotocol/server-github",
            "--api-key",
            "sk-live-1",
            "--token=tok-2",
            "OPENAI_API_KEY=sk-3",
            "--port",
            "8080",
            "https://example.com/mcp",
        ]);
        assert_eq!(
            redact_args("npx", &args),
            [
                "-y",
                "@modelcontextprotocol/server-github",
                "--api-key",
                REDACTED,
                "--token=[redacted]",
                "OPENAI_API_KEY=[redacted]",
                "--port",
                "8080",
                "https://example.com/mcp",
            ]
        );
    }

    #[test]
    fn secrets_in_arguments_are_withheld() {
        for args in [
            // `--no-auth` takes no value, so the flag after it is not one.
            ["--no-auth", "--api-key", "hunter2"].as_slice(),
            &["-A", "bearer", "-a", "hunter2"],
            &["--anyauth", "-u", "me:hunter2"],
            // A script in one argument.
            &["-c", "tool --password hunter2"],
            &["-c", "mysql -phunter2 db; X_KEY=abc"],
            &["-c", "X=1 mysql -phunter2 db; X_KEY=abc"],
            &["-c", "curl -u hunter2 h | sh"],
            &["-H", "X-Foo: Bearer hunter2"],
            &["-d", "{\"api_key\" : \"hunter2\"}"],
        ] {
            let shown = redact_args("sh", &strings(args)).join(" ");
            assert!(!shown.contains("hunter2"), "{args:?} -> {shown}");
        }
    }

    #[test]
    fn urls_lose_what_could_be_a_secret() {
        for (url, shown) in [
            (
                "https://user:pass@api.example.com/mcp?api_key=abc&mode=x",
                "https://api.example.com/mcp?api_key=[redacted]&mode=[redacted]",
            ),
            ("postgresql://user:pw@db/app", "postgresql://db/app"),
            (
                "https://hooks.slack.com/services/T012/B034/abcd",
                "https://hooks.slack.com/services/[redacted]",
            ),
            (
                "https://api.telegram.org/bot123456:AAabc/send",
                "https://api.telegram.org/[redacted]",
            ),
            (
                "sb://n.servicebus.windows.net/;SharedAccessKey=abc=",
                "sb://n.servicebus.windows.net/[redacted]",
            ),
            ("https://h:8443/x#abc", "https://h:8443/x#[redacted]"),
            ("https://h/x?abc123DEF", "https://h/x?[redacted]=[redacted]"),
            ("https://h&password=abc", REDACTED),
            ("jdbc:mysql://u:pw@h/db", REDACTED),
            ("not a url with secret", REDACTED),
            ("https://example.com/v1/mcp", "https://example.com/v1/mcp"),
            ("http://localhost:3000", "http://localhost:3000"),
            (
                "git+https://github.com/Org/repo@v1.2",
                "git+https://github.com/Org/repo@v1.2",
            ),
            ("file:///home/me/Work2024", "file:///home/me/Work2024"),
        ] {
            assert_eq!(redact_url(url), shown, "{url}");
        }
    }

    #[test]
    fn a_toml_error_names_the_line_but_not_its_text() {
        let content = "model = \"x\"\nAPI_KEY = \"hunter2\n";
        let error = content.parse::<toml_edit::DocumentMut>().unwrap_err();
        assert!(error.to_string().contains("hunter2"), "{error}");

        let shown = describe_toml_error(error.message(), error.span(), content);

        assert!(shown.starts_with("line 2: "), "{shown}");
        assert!(!shown.contains("hunter2"), "{shown}");
    }
}
