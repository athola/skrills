//! Setup and installation logic for `skrills setup`. Its own crate because
//! both the CLI and the MCP server (which reports whether setup ran) use it.
//!
//! Handles first-run detection, interactive setup, reinstallation, and uninstallation
//! for Claude Code, Codex, and GitHub Copilot clients, and supports a universal
//! `~/.agents/skills` directory.

#![deny(unsafe_code)]

use anyhow::{anyhow, Context, Result};
use inquire::{Confirm, Select, Text};
use skrills_sync::redact::describe_toml_error;
use skrills_sync::{copilot_mcp_config_path, copilot_server_entry, McpServer, SkipReason};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Supported client types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Client {
    Claude,
    Codex,
    Copilot,
    Cursor,
}

impl Client {
    /// Returns the default base directory for this client.
    ///
    /// For Copilot, the directory the sync adapter resolves, so setup and
    /// sync write to the same place Copilot CLI reads.
    pub fn base_dir(&self) -> Result<PathBuf> {
        let home = dirs::home_dir().ok_or_else(|| anyhow!("Cannot determine home directory"))?;
        Ok(match self {
            Client::Claude => home.join(".claude"),
            Client::Codex => home.join(".codex"),
            Client::Copilot => {
                use skrills_sync::adapters::traits::AgentAdapter;
                skrills_sync::CopilotAdapter::new()?.config_root()
            }
            Client::Cursor => home.join(".cursor"),
        })
    }

    /// Returns the default binary directory for this client.
    pub fn default_bin_dir(&self) -> Result<PathBuf> {
        Ok(self.base_dir()?.join("bin"))
    }

    /// Returns the name as a string.
    pub fn as_str(&self) -> &'static str {
        match self {
            Client::Claude => "claude",
            Client::Codex => "codex",
            Client::Copilot => "copilot",
            Client::Cursor => "cursor",
        }
    }

    /// Parses from string.
    pub(crate) fn from_str(s: &str) -> Result<Self> {
        match s.to_lowercase().as_str() {
            "claude" => Ok(Client::Claude),
            "codex" => Ok(Client::Codex),
            "copilot" => Ok(Client::Copilot),
            "cursor" => Ok(Client::Cursor),
            _ => Err(anyhow!(
                "Invalid client: {}. Must be 'claude', 'codex', 'copilot', 'cursor', 'both' \
                 (claude and codex) or 'all'",
                s
            )),
        }
    }
}

/// Configuration for a setup operation.
#[derive(Debug, Clone)]
pub struct SetupConfig {
    pub clients: Vec<Client>,
    pub bin_dir: PathBuf,
    pub reinstall: bool,
    pub uninstall: bool,
    pub add: bool,
    pub yes: bool,
    pub universal: bool,
    pub mirror_source: Option<PathBuf>,
    /// Also copy skills from `~/.claude/plugins/marketplaces` in the
    /// universal sync. Off by default: those belong to plugins that are not
    /// installed.
    pub include_marketplace: bool,
}

/// Checks if skrills is already set up for a given client.
///
/// Setup is detected by checking for MCP server registration:
/// - Claude: `mcpServers.skrills` in ~/.claude.json (user scope), or in the
///   fallback ~/.claude/.mcp.json
/// - Codex: `mcp_servers.skrills` in config.toml
/// - Copilot: `mcpServers.skrills` in mcp-config.json. The mcp_servers.json
///   older releases wrote does not count: Copilot CLI never reads it
/// - Cursor: `mcpServers.skrills` in mcp.json
///
/// A config that is there but cannot be read or parsed is an error: it may
/// hold a registration.
pub fn is_setup(client: Client) -> Result<bool> {
    Ok(registration(client)?.is_some())
}

/// The `skrills` MCP server entry in `client`'s config, if there is one.
fn registration(client: Client) -> Result<Option<serde_json::Value>> {
    let base_dir = client.base_dir()?;
    match client {
        Client::Claude => {
            // `claude mcp add --scope user` records the server in ~/.claude.json;
            // .mcp.json is what setup writes when the CLI is unavailable.
            let user = json_skrills_entry(&base_dir.with_file_name(".claude.json"))?;
            match user {
                Some(entry) => Ok(Some(entry)),
                None => json_skrills_entry(&base_dir.join(".mcp.json")),
            }
        }
        Client::Codex => {
            let (content, _) = read_codex_config(&base_dir.join("config.toml"))?;
            let config: serde_json::Value = toml::from_str(&content).map_err(|e| {
                anyhow::anyhow!(describe_toml_error(e.message(), e.span(), &content))
            })?;
            Ok(config["mcp_servers"].get("skrills").cloned())
        }
        Client::Copilot => json_skrills_entry(&copilot_mcp_config_path(&base_dir)),
        Client::Cursor => json_skrills_entry(&base_dir.join("mcp.json")),
    }
}

/// `mcpServers.skrills` in the JSON config at `path`.
fn json_skrills_entry(path: &Path) -> Result<Option<serde_json::Value>> {
    let config = read_mcp_json(path)?;
    let servers = config.get("mcpServers");
    Ok(servers.and_then(|s| s.get("skrills")).cloned())
}

/// Every client, with the name the prompts show.
const CLIENTS: [(&str, Client); 4] = [
    ("Claude Code", Client::Claude),
    ("Codex", Client::Codex),
    ("Copilot", Client::Copilot),
    ("Cursor", Client::Cursor),
];

/// The clients skrills is set up for, the ones it is not, and one message per
/// client whose config cannot tell.
#[derive(Default)]
struct SetupState {
    done: Vec<&'static str>,
    missing: Vec<&'static str>,
    unknown: Vec<String>,
}

fn setup_state() -> SetupState {
    let mut state = SetupState::default();
    for (name, client) in CLIENTS {
        match is_setup(client) {
            Ok(true) => state.done.push(name),
            Ok(false) => state.missing.push(name),
            Err(e) => state.unknown.push(format!("{name}: {e:#}")),
        }
    }
    state
}

/// Detects if this is the first run (no setup for any client).
///
/// A client whose config cannot be read or parsed counts as not set up. Use
/// [`check_first_run`] to be told about it instead.
pub fn is_first_run() -> Result<bool> {
    Ok(setup_state().done.is_empty())
}

/// [`is_first_run`], but fails when no client is known to be set up and a
/// config that may hold a registration cannot be read or parsed.
pub fn check_first_run() -> Result<bool> {
    let state = setup_state();
    if !state.done.is_empty() {
        return Ok(false);
    }
    if !state.unknown.is_empty() {
        return Err(anyhow!("{}", state.unknown.join("\n")));
    }
    Ok(true)
}

/// Prompts the user to run setup on first run.
/// Returns true if user wants to proceed with setup.
pub fn prompt_first_run_setup() -> Result<bool> {
    println!("\nSkrills is not configured on this system.");
    println!("Setup installs the binary and registers skrills as an MCP server.\n");

    Confirm::new("Would you like to run setup now?")
        .with_default(true)
        .prompt()
        .context("Failed to get user confirmation")
}

/// Interactive setup flow.
#[allow(clippy::too_many_arguments)]
pub fn interactive_setup(
    client_arg: Option<String>,
    bin_dir_arg: Option<PathBuf>,
    reinstall: bool,
    uninstall: bool,
    add: bool,
    yes: bool,
    universal: bool,
    mirror_source: Option<PathBuf>,
    include_marketplace: bool,
) -> Result<SetupConfig> {
    // Uninstall removes what is configured, so it has nothing to ask here:
    // `run_setup` detects the clients and confirms each one.
    if uninstall {
        let clients = client_arg.as_deref().map(parse_clients).transpose()?;
        return Ok(SetupConfig {
            clients: clients.unwrap_or_default(),
            bin_dir: bin_dir_arg.unwrap_or_default(),
            reinstall,
            uninstall,
            add,
            yes,
            universal,
            mirror_source,
            include_marketplace,
        });
    }

    let clients = if let Some(ref client_str) = client_arg {
        parse_clients(client_str)?
    } else if !yes {
        prompt_clients(add)?
    } else {
        return Err(anyhow!("--client required in non-interactive mode (--yes)"));
    };

    // Determine bin_dir
    let bin_dir = if let Some(dir) = bin_dir_arg {
        dir
    } else if !yes {
        prompt_bin_dir(&clients)?
    } else {
        // Use default for first client
        clients[0].default_bin_dir()?
    };
    // Clients start the registered command from directories of their own.
    let bin_dir = std::path::absolute(&bin_dir)
        .with_context(|| format!("Invalid binary directory: {}", bin_dir.display()))?;

    // Prompt for universal sync if not specified
    let universal = if !yes && !universal {
        Confirm::new("Sync skills to universal ~/.agents/skills directory?")
            .with_default(false)
            .prompt()?
    } else {
        universal
    };

    Ok(SetupConfig {
        clients,
        bin_dir,
        reinstall,
        uninstall,
        add,
        yes,
        universal,
        mirror_source,
        include_marketplace,
    })
}

/// Parses client string into a list of clients.
fn parse_clients(s: &str) -> Result<Vec<Client>> {
    match s.to_lowercase().as_str() {
        "both" => Ok(vec![Client::Claude, Client::Codex]),
        "all" => Ok(vec![
            Client::Claude,
            Client::Codex,
            Client::Copilot,
            Client::Cursor,
        ]),
        _ => Ok(vec![Client::from_str(s)?]),
    }
}

/// The clients `setup --add` can offer: the ones not set up yet. A client
/// whose config cannot be read is named instead of offered, since it may be
/// set up already.
fn clients_to_add(state: SetupState) -> Result<Vec<&'static str>> {
    if state.missing.is_empty() {
        if !state.unknown.is_empty() {
            return Err(anyhow!(
                "No client left to add, but these could not be checked:\n{}",
                state.unknown.join("\n")
            ));
        }
        return Err(anyhow!(
            "All clients (Claude Code, Codex, Copilot, Cursor) are already set up. Use --reinstall to reconfigure."
        ));
    }
    for problem in &state.unknown {
        eprintln!("Not offered, its config cannot be read: {problem}");
    }
    Ok(state.missing)
}

/// Prompts user to select clients.
fn prompt_clients(add_mode: bool) -> Result<Vec<Client>> {
    if add_mode {
        let options = clients_to_add(setup_state())?;

        if options.len() == 1 {
            println!(
                "Setting up for {} (the only client not yet configured)",
                options[0]
            );
            return Ok(vec![parse_client_selection(options[0])?]);
        }

        let selection =
            Select::new("Which client would you like to add?", options.clone()).prompt()?;

        Ok(vec![parse_client_selection(selection)?])
    } else {
        let options = vec!["Claude Code", "Codex", "Copilot", "Cursor", "All"];
        let selection =
            Select::new("Which client would you like to set up?", options.clone()).prompt()?;

        match selection {
            "All" => Ok(vec![
                Client::Claude,
                Client::Codex,
                Client::Copilot,
                Client::Cursor,
            ]),
            other => Ok(vec![parse_client_selection(other)?]),
        }
    }
}

/// Prompts user for binary installation directory.
fn prompt_bin_dir(clients: &[Client]) -> Result<PathBuf> {
    let default = clients[0].default_bin_dir()?;
    let default_str = default.display().to_string();

    let input = Text::new("Binary installation directory")
        .with_default(&default_str)
        .prompt()?;

    if input.trim().is_empty() {
        Ok(default)
    } else {
        Ok(PathBuf::from(shellexpand::tilde(&input).into_owned()))
    }
}

fn parse_client_selection(name: &str) -> Result<Client> {
    match name {
        "Claude Code" => Ok(Client::Claude),
        "Codex" => Ok(Client::Codex),
        "Copilot" => Ok(Client::Copilot),
        "Cursor" => Ok(Client::Cursor),
        other => Err(anyhow!("Unknown client: {}", other)),
    }
}

/// Runs the setup process.
pub fn run_setup(config: SetupConfig) -> Result<()> {
    let current_exe =
        std::env::current_exe().context("Failed to determine current executable path")?;
    run_setup_with(&config, &current_exe, &run_claude_cli)
}

fn run_setup_with(config: &SetupConfig, current_exe: &Path, claude: ClaudeCli) -> Result<()> {
    if config.uninstall {
        return run_uninstall(config, claude);
    }

    let mut failures = Vec::new();
    let mut ready = Vec::new();
    for client in &config.clients {
        match setup_client(*client, config, current_exe, claude) {
            Ok(()) => ready.push(*client),
            Err(e) => failures.push(client_failure(client.as_str(), "setup", e)?),
        }
    }

    // Perform universal sync if requested
    let mut universal = false;
    if config.universal {
        match sync_universal(config) {
            Ok(()) => universal = true,
            Err(e) => failures.push(client_failure("universal skills sync", "setup", e)?),
        }
    }

    if failures.is_empty() {
        println!("\nSetup complete!");
    }
    print_next_steps(&ready, universal);
    all_succeeded("setup", &failures)
}

/// Says that one step of `task` failed, and keeps its reason for
/// [`all_succeeded`] so the steps after it still run. A prompt that was
/// cancelled, or could not be shown, ends the whole command instead.
fn client_failure(name: &str, task: &str, error: anyhow::Error) -> Result<String> {
    if error.is::<inquire::InquireError>() {
        return Err(error);
    }
    println!("{name} {task} failed");
    Ok(format!("{name}: {error:#}"))
}

/// The error naming every step that failed, if any did.
fn all_succeeded(task: &str, failures: &[String]) -> Result<()> {
    if failures.is_empty() {
        return Ok(());
    }
    Err(anyhow!(
        "{task} did not finish for:\n  {}",
        failures.join("\n  ")
    ))
}

/// Sets up one client, or leaves it as it is when it is already set up and
/// nobody asked for more.
fn setup_client(
    client: Client,
    config: &SetupConfig,
    current_exe: &Path,
    claude: ClaudeCli,
) -> Result<()> {
    let name = client.as_str();
    let registered = registration(client)?;
    // Whether an existing registration is pointed at the new binary.
    let mut replace = config.reinstall;
    // The working registration setup is about to move without being asked.
    let mut moved_from = None;

    if let (false, Some(entry)) = (config.reinstall, &registered) {
        if !config.add && !config.yes {
            let proceed = Confirm::new(&format!("{name} is already set up. Reinstall?"))
                .with_default(false)
                .prompt()?;
            if !proceed {
                println!("Skipping {name} setup");
                return Ok(());
            }
            replace = true;
        } else {
            let target = installed_binary_path(&config.bin_dir);
            match registered_binary(entry, &target, current_exe)? {
                Registered::Gone => replace = true,
                Registered::OlderInstall(old) => {
                    replace = true;
                    moved_from = Some(old);
                }
                kept => {
                    if let Registered::Other(other) = kept {
                        print_kept(name, &other, &target);
                    } else {
                        println!(
                            "{name} is already set up, skipping (use --reinstall to override)"
                        );
                    }
                    if client == Client::Copilot {
                        remove_legacy_copilot_entry(&client.base_dir()?);
                    }
                    return Ok(());
                }
            }
        }
    }

    println!("\nSetting up skrills for {name}...");
    let bin_dir = &config.bin_dir;
    let result = match client {
        Client::Claude => setup_claude(bin_dir, current_exe, replace, claude),
        Client::Codex => setup_codex(bin_dir, current_exe, replace),
        Client::Copilot => setup_copilot(bin_dir, current_exe, replace),
        Client::Cursor => setup_cursor(bin_dir, current_exe, replace),
    };
    match (result, moved_from) {
        // Nobody asked for the move, and the client still starts the binary
        // it started before.
        (Err(e), Some(old)) if registration(client).ok() == Some(registered) => {
            println!("  Warning: {e:#}");
            print_kept(name, &old, &installed_binary_path(bin_dir));
            Ok(())
        }
        (result, _) => {
            result?;
            println!("{name} setup complete!");
            Ok(())
        }
    }
}

/// Says which binary a client keeps starting, and how to change that.
fn print_kept(name: &str, registered: &str, target: &Path) {
    println!(
        "Warning: {name} is already set up with {registered}, not {}. Run setup with \
         --reinstall to change it.",
        target.display()
    );
}

/// How the command a client starts relates to the binary setup installs.
enum Registered {
    /// The same file.
    Current,
    /// Nothing that can start: no command, or a skrills path with no file.
    Gone,
    /// A copy setup or an installer made earlier, in another directory.
    OlderInstall(String),
    /// Anything else: a wrapper, a build tree, a copy `cargo install` keeps
    /// up to date, `skrills` found through `PATH`, or a server reached by
    /// `url`. Somebody chose it, so only `--reinstall` changes it.
    Other(String),
}

fn registered_binary(
    entry: &serde_json::Value,
    target: &Path,
    current_exe: &Path,
) -> Result<Registered> {
    let Some(command) = entry.get("command").and_then(|c| c.as_str()) else {
        return Ok(match entry.get("url").and_then(|url| url.as_str()) {
            Some(url) => Registered::Other(url.to_string()),
            None => Registered::Gone,
        });
    };
    let path = Path::new(command);
    if same_file(path, target) {
        return Ok(Registered::Current);
    }
    let named_skrills = path.file_name() == installed_binary_path(Path::new("")).file_name();
    if !path.is_absolute() || !named_skrills {
        return Ok(Registered::Other(command.to_string()));
    }
    if matches!(path.try_exists(), Ok(false)) {
        return Ok(Registered::Gone);
    }
    // Only the binary that is itself the new install takes over: setup run
    // from a build tree would otherwise move a client off its release.
    let installed = same_file(target, current_exe)
        && path
            .parent()
            .is_some_and(|dir| install_dirs().iter().any(|known| known == dir));
    Ok(if installed {
        Registered::OlderInstall(command.to_string())
    } else {
        Registered::Other(command.to_string())
    })
}

/// The directories setup and the install scripts put `skrills` in unless told
/// otherwise.
fn install_dirs() -> Vec<PathBuf> {
    let clients = [
        Client::Claude,
        Client::Codex,
        Client::Copilot,
        Client::Cursor,
    ];
    clients
        .iter()
        .filter_map(|client| client.default_bin_dir().ok())
        .chain(dirs::home_dir().map(|home| home.join(".skrills/bin")))
        .collect()
}

/// What a `claude` CLI invocation reported.
pub(crate) struct ClaudeCliOutcome {
    success: bool,
    stderr: String,
}

/// Runs the `claude` CLI with some arguments and, if given, text on stdin.
/// Injected so tests never touch the developer's real Claude configuration.
type ClaudeCli<'a> = &'a dyn Fn(&[&OsStr], Option<&str>) -> std::io::Result<ClaudeCliOutcome>;

fn run_claude_cli(args: &[&OsStr], input: Option<&str>) -> std::io::Result<ClaudeCliOutcome> {
    use std::io::Write;
    use std::process::Stdio;

    let mut child = Command::new("claude")
        .args(args)
        .stdin(match input {
            Some(_) => Stdio::piped(),
            None => Stdio::null(),
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let (Some(mut stdin), Some(input)) = (child.stdin.take(), input) {
        // A CLI that exits without reading closes the pipe; its exit status
        // says what went wrong.
        let _ = stdin.write_all(input.as_bytes());
    }
    let output = child.wait_with_output()?;
    Ok(ClaudeCliOutcome {
        success: output.status.success(),
        stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
    })
}

/// Path of the installed `skrills` binary inside `bin_dir`, with the
/// platform's executable suffix (`.exe` on Windows).
pub(crate) fn installed_binary_path(bin_dir: &Path) -> PathBuf {
    bin_dir.join(format!("skrills{}", std::env::consts::EXE_SUFFIX))
}

/// Whether `a` and `b` name the same file, also through symlinks. Copying a
/// file onto itself truncates it, so a textual comparison is not enough.
fn same_file(a: &Path, b: &Path) -> bool {
    a == b
        || matches!(
            (a.canonicalize(), b.canonicalize()),
            (Ok(ca), Ok(cb)) if ca == cb
        )
}

/// Copies `source` over `dest` through a temp file and a rename. Writing into
/// `dest` fails with "Text file busy" while it runs, as it does whenever an
/// MCP client has the server open.
fn replace_binary(source: &Path, dest: &Path) -> std::io::Result<()> {
    // A symlinked destination keeps its link.
    let dest = dest.canonicalize().unwrap_or_else(|_| dest.to_path_buf());
    let name = dest.file_name().unwrap_or_default().to_string_lossy();
    let tmp = dest.with_file_name(format!(".{name}.skrills-tmp-{}", std::process::id()));
    let replaced = (|| {
        fs::copy(source, &tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755))?;
        }
        fs::rename(&tmp, &dest)
    })();
    if replaced.is_err() {
        // The copy or rename error is the one worth reporting.
        let _ = fs::remove_file(&tmp);
    }
    replaced
}

/// Copies the running binary into `bin_dir` (and `~/.cargo/bin`) and returns
/// the installed path.
fn install_binary(bin_dir: &Path, current_exe: &Path) -> Result<PathBuf> {
    fs::create_dir_all(bin_dir)
        .context(format!("Failed to create directory: {}", bin_dir.display()))?;

    let target_bin = installed_binary_path(bin_dir);
    if !same_file(&target_bin, current_exe) {
        replace_binary(current_exe, &target_bin)
            .context(format!("Failed to copy binary to {}", target_bin.display()))?;

        println!("  Installed binary to {}", target_bin.display());
    }

    copy_to_cargo_bin(&target_bin)?;
    Ok(target_bin)
}

/// Sets up Claude Code integration.
fn setup_claude(
    bin_dir: &Path,
    current_exe: &Path,
    replace: bool,
    claude: ClaudeCli,
) -> Result<()> {
    let home = dirs::home_dir().ok_or_else(|| anyhow!("Cannot determine home directory"))?;
    let target_bin = install_binary(bin_dir, current_exe)?;
    register_claude_mcp_with(&home.join(".claude"), &target_bin, replace, claude)
}

/// Registers `skrills` MCP server with Claude Code.
fn register_claude_mcp_with(
    base_dir: &Path,
    bin_path: &Path,
    replace: bool,
    claude: ClaudeCli,
) -> Result<()> {
    let config = base_dir.with_file_name(".claude.json");
    let mut registered = json_skrills_entry(&config)?;
    let mut replace = replace;
    if registered.is_none() {
        // A replacement that was cut short left the entry only in its backup:
        // put it back, then finish the job.
        if let Some(entry) = read_claude_backup(&config)? {
            restore_claude_entry(&config, entry.clone())?;
            registered = Some(entry);
            replace = true;
        }
    }
    // `claude mcp add` refuses a name it already has, so an existing user
    // registration is kept or replaced here.
    if let Some(entry) = registered {
        remove_claude_backup(&config)?;
        let command = bin_path.display().to_string();
        if !replace || entry["command"] == command.as_str() {
            println!("  MCP server already registered in ~/.claude.json");
            return Ok(());
        }
        return replace_claude_entry(&config, entry, &command, claude);
    }
    // User scope, so the registration lands in ~/.claude.json where
    // `is_setup` looks for it. The CLI default (local scope) registers the
    // server for the current directory only.
    let args: [&OsStr; 9] = [
        "mcp".as_ref(),
        "add".as_ref(),
        "--scope".as_ref(),
        "user".as_ref(),
        "--transport".as_ref(),
        "stdio".as_ref(),
        "skrills".as_ref(),
        "--".as_ref(),
        bin_path.as_os_str(),
    ];
    let mut with_serve: Vec<&OsStr> = args.to_vec();
    with_serve.push("serve".as_ref());
    match claude(&with_serve, None) {
        Ok(outcome) if outcome.success => {
            println!("  Registered MCP server with 'claude mcp add --scope user'");
            return Ok(());
        }
        Ok(outcome) => {
            println!(
                "  'claude mcp add' failed ({}), manually updating .mcp.json",
                if outcome.stderr.is_empty() {
                    "no error output"
                } else {
                    outcome.stderr.as_str()
                }
            );
        }
        Err(e) => {
            println!("  'claude' command not available ({e}), manually updating .mcp.json");
        }
    }

    let mcp_path = base_dir.join(".mcp.json");
    let mut mcp_config = read_mcp_json(&mcp_path)?;
    add_mcp_server_entry(&mut mcp_config, bin_path)?;
    write_mcp_json(&mcp_path, &mcp_config)?;
    println!("  Updated {}", mcp_path.display());

    Ok(())
}

/// Re-registers the user-scope server in `config` (`~/.claude.json`) with a
/// new `command`, keeping the rest of `entry` (`env`, `args`).
///
/// The entry goes to `claude` on stdin: `env` can hold secrets, and other
/// users can read a command line. A Claude Code too old to read it there, or
/// run inside a Claude Code session, fails; the old entry is then written
/// back to the file.
///
/// Until then a private file beside the config holds the old entry too: once
/// `remove` has run, a crash or a failed write would lose it.
fn replace_claude_entry(
    config: &Path,
    entry: serde_json::Value,
    command: &str,
    claude: ClaudeCli,
) -> Result<()> {
    let run = |args: &[&str], input: Option<&str>| -> Result<()> {
        let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        let outcome = claude(&args, input).context("could not run the 'claude' command")?;
        if !outcome.success {
            return Err(anyhow!("'claude' failed: {}", outcome.stderr));
        }
        Ok(())
    };

    let mut updated = entry.clone();
    updated["command"] = command.into();
    let backup = claude_backup_path(config);
    skrills_sync::write_private_file(&backup, entry.to_string().as_bytes()).with_context(|| {
        format!(
            "could not save the MCP registration to {}; it was left unchanged",
            backup.display()
        )
    })?;
    let replaced = run(&["mcp", "remove", "--scope", "user", "skrills"], None).and_then(|()| {
        let add = ["mcp", "add-json", "--scope", "user", "skrills", "-"];
        run(&add, Some(&updated.to_string())).context(
            "setup passes the entry to 'claude mcp add-json' on stdin, which needs a current \
             Claude Code and is refused inside a Claude Code session: run setup from your own \
             terminal",
        )
    });
    if let Err(e) = replaced {
        let kept = if json_skrills_entry(config).is_ok_and(|now| now.as_ref() == Some(&entry)) {
            Ok("it was left unchanged")
        } else {
            restore_claude_entry(config, entry).map(|()| "the previous one was restored")
        };
        let kept = match kept {
            Ok(kept) => {
                remove_claude_backup(config)?;
                kept.to_string()
            }
            Err(e) => format!(
                "the previous one was removed and could not be put back ({e:#}). It is saved in \
                 {}, and setup uses it when you run it again",
                backup.display()
            ),
        };
        return Err(e.context(format!("could not replace the MCP registration; {kept}")));
    }
    remove_claude_backup(config)?;
    println!("  Updated the MCP server registration with 'claude mcp add-json --scope user'");
    Ok(())
}

/// Where [`replace_claude_entry`] keeps the entry it is replacing in `config`.
fn claude_backup_path(config: &Path) -> PathBuf {
    config.with_file_name(".claude.json.skrills-backup")
}

/// The entry an interrupted [`replace_claude_entry`] left behind.
fn read_claude_backup(config: &Path) -> Result<Option<serde_json::Value>> {
    let backup = claude_backup_path(config);
    let Some(text) = read_if_present(&backup)? else {
        return Ok(None);
    };
    serde_json::from_str(&text).map(Some).with_context(|| {
        format!(
            "{} does not hold the MCP registration setup saved there; delete it, then rerun setup",
            backup.display()
        )
    })
}

/// Deletes the backup, which can hold the secrets in the entry's `env`.
fn remove_claude_backup(config: &Path) -> Result<()> {
    let backup = claude_backup_path(config);
    match fs::remove_file(&backup) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("could not delete {}", backup.display()))
        }
        _ => Ok(()),
    }
}

fn restore_claude_entry(config: &Path, entry: serde_json::Value) -> Result<()> {
    let mut root = read_mcp_json(config)?;
    insert_mcp_server(&mut root, entry)?;
    write_mcp_json(config, &root)
}

/// The text of the file at `path`, or `None` when there is no file. Any other
/// failure is an error, so an unreadable config is not taken for a missing one.
fn read_if_present(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("Failed to read {}", path.display())),
    }
}

/// Reads a client's MCP JSON config as an object.
///
/// A missing file is an empty object. A file that does not parse, or whose
/// root is not an object, is an error: rewriting it would delete every other
/// server the user registered.
pub(crate) fn read_mcp_json(path: &Path) -> Result<serde_json::Map<String, serde_json::Value>> {
    let Some(content) = read_if_present(path)? else {
        return Ok(serde_json::Map::new());
    };
    let value: serde_json::Value = serde_json::from_str(&content).with_context(|| {
        format!(
            "{} is not valid JSON; fix or move it, then rerun setup (it was left unchanged)",
            path.display()
        )
    })?;
    match value {
        serde_json::Value::Object(map) => Ok(map),
        _ => Err(anyhow!(
            "{} does not hold a JSON object; fix or move it, then rerun setup (it was left unchanged)",
            path.display()
        )),
    }
}

fn write_mcp_json(path: &Path, config: &serde_json::Map<String, serde_json::Value>) -> Result<()> {
    write_user_file(path, &serde_json::to_string_pretty(config)?)
}

/// Replaces a user's config file the way sync does: whole or not at all,
/// through a symlink, and private when it is new.
fn write_user_file(path: &Path, content: &str) -> Result<()> {
    skrills_sync::write_private_file(path, content.as_bytes())
        .with_context(|| format!("Failed to write {}", path.display()))
}

/// Inserts (or replaces) the `skrills` entry under `mcpServers`.
pub(crate) fn add_mcp_server_entry(
    config: &mut serde_json::Map<String, serde_json::Value>,
    bin_path: &Path,
) -> Result<()> {
    insert_mcp_server(config, stdio_entry(bin_path))
}

/// The entry Claude Code and Cursor read.
fn stdio_entry(bin_path: &Path) -> serde_json::Value {
    serde_json::json!({
        "type": "stdio",
        "command": bin_path.display().to_string(),
        "args": ["serve"]
    })
}

fn insert_mcp_server(
    config: &mut serde_json::Map<String, serde_json::Value>,
    entry: serde_json::Value,
) -> Result<()> {
    config
        .entry("mcpServers")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or_else(|| anyhow!("`mcpServers` is not a JSON object"))?
        .insert("skrills".to_string(), entry);
    Ok(())
}

/// Registers `new_entry` in a JSON MCP config.
///
/// An entry that is already there is left alone, unless `replace` is set:
/// then only its `command` changes to the new one, and the `env`, `args` and
/// other keys stay as the user has them.
fn register_json_mcp(mcp_path: &Path, new_entry: serde_json::Value, replace: bool) -> Result<()> {
    let mut mcp_config = read_mcp_json(mcp_path)?;
    let existing = mcp_config
        .get_mut("mcpServers")
        .and_then(|servers| servers.get_mut("skrills"));
    match existing {
        Some(entry) if !replace || entry["command"] == new_entry["command"] => {
            println!("  MCP server already registered in {}", mcp_path.display());
            return Ok(());
        }
        Some(serde_json::Value::Object(entry)) => {
            entry.insert("command".to_string(), new_entry["command"].clone());
        }
        _ => insert_mcp_server(&mut mcp_config, new_entry)
            .with_context(|| format!("could not register in {}", mcp_path.display()))?,
    }
    write_mcp_json(mcp_path, &mcp_config)?;
    println!("  Registered MCP server in {}", mcp_path.display());
    Ok(())
}

/// Removes `mcpServers.skrills` from a JSON MCP config, dropping an emptied
/// `mcpServers` key and deleting the file when nothing else is left.
fn unregister_json_mcp(mcp_path: &Path) -> Result<()> {
    let mut mcp_config = read_mcp_json(mcp_path)?;
    let Some(servers) = mcp_config
        .get_mut("mcpServers")
        .and_then(|s| s.as_object_mut())
    else {
        return Ok(());
    };
    if servers.remove("skrills").is_none() {
        return Ok(());
    }
    if servers.is_empty() {
        mcp_config.remove("mcpServers");
    }
    if mcp_config.is_empty() {
        fs::remove_file(mcp_path)?;
        println!("  Removed {}", mcp_path.display());
    } else {
        write_mcp_json(mcp_path, &mcp_config)?;
        println!("  Removed MCP registration from {}", mcp_path.display());
    }
    Ok(())
}

/// Sets up Codex integration.
fn setup_codex(bin_dir: &Path, current_exe: &Path, replace: bool) -> Result<()> {
    let home = dirs::home_dir().ok_or_else(|| anyhow!("Cannot determine home directory"))?;
    let base_dir = home.join(".codex");
    fs::create_dir_all(&base_dir).context("Failed to create .codex directory")?;
    let target_bin = install_binary(bin_dir, current_exe)?;
    register_codex_mcp(&base_dir, &target_bin, replace)
}

/// Comment setup writes directly above the `[mcp_servers.skrills]` header.
const CODEX_MCP_COMMENT: &str = "# Skrills MCP server for skill management";

/// Whether a config.toml line is a table or array-of-tables header.
fn is_toml_header(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.starts_with('[')
        && trimmed
            .split('#')
            .next()
            .is_some_and(|code| code.trim_end().ends_with(']'))
}

/// Renders the `[mcp_servers.skrills]` table. The path goes through the TOML
/// serializer so backslashes and quotes in it are escaped.
fn codex_mcp_entry(skrills_bin: &Path) -> String {
    let command = toml::Value::String(skrills_bin.display().to_string());
    format!(
        "\n{CODEX_MCP_COMMENT}\n[mcp_servers.skrills]\ncommand = {command}\ntype = \"stdio\"\nargs = [\"serve\"]\n"
    )
}

/// Reads Codex's config.toml as text and as a document that keeps comments
/// and layout when edited. A missing file is empty; one that does not parse
/// is an error, since an edit to it could not be checked.
fn read_codex_config(path: &Path) -> Result<(String, toml_edit::DocumentMut)> {
    let content = read_if_present(path)?.unwrap_or_default();
    let config = content.parse().map_err(|e: toml_edit::TomlError| {
        anyhow::anyhow!(
            "{} is not valid TOML; fix or move it, then rerun setup (it was left unchanged): {}",
            path.display(),
            describe_toml_error(e.message(), e.span(), &content)
        )
    })?;
    Ok((content, config))
}

/// The `mcp_servers.skrills` item, in whichever form the file spells it.
fn codex_skrills_item(config: &mut toml_edit::DocumentMut) -> Option<&mut toml_edit::Item> {
    config
        .get_mut("mcp_servers")?
        .as_table_like_mut()?
        .get_mut("skrills")
}

/// Registers `skrills` MCP server in Codex's config.toml.
fn register_codex_mcp(base_dir: &Path, skrills_bin: &Path, replace: bool) -> Result<()> {
    let config_path = base_dir.join("config.toml");
    let (content, mut config) = read_codex_config(&config_path)?;

    match codex_skrills_item(&mut config) {
        Some(_) if !replace => println!("  MCP server already registered in config.toml"),
        Some(entry) => {
            set_codex_mcp_command(entry, skrills_bin)
                .with_context(|| format!("could not update {}", config_path.display()))?;
            write_user_file(&config_path, &config.to_string())?;
            println!(
                "  Updated the MCP server command in {}",
                config_path.display()
            );
        }
        None => {
            let updated = add_codex_mcp_entry(content, config, skrills_bin)
                .with_context(|| format!("could not register in {}", config_path.display()))?;
            write_user_file(&config_path, &updated)?;
            println!("  Registered MCP server in {}", config_path.display());
        }
    }

    ensure_codex_skills_feature_enabled(&config_path)
}

/// `content` with the skrills server added: as a table at the end, or, where
/// `mcp_servers` is written inline or with dotted keys and a table would make
/// the file invalid, as one more server in that form.
fn add_codex_mcp_entry(
    mut content: String,
    mut config: toml_edit::DocumentMut,
    skrills_bin: &Path,
) -> Result<String> {
    if !content.is_empty() && !content.ends_with('\n') {
        content.push('\n');
    }
    content.push_str(&codex_mcp_entry(skrills_bin));
    if content.parse::<toml_edit::DocumentMut>().is_ok() {
        return Ok(content);
    }

    let parent = &mut config["mcp_servers"];
    let mut entry = toml_edit::InlineTable::new();
    entry.insert("command", skrills_bin.display().to_string().into());
    entry.insert("type", "stdio".into());
    entry.insert("args", toml_edit::Array::from_iter(["serve"]).into());
    parent
        .as_table_like_mut()
        .ok_or_else(|| anyhow!("`mcp_servers` is not a table; edit it by hand"))?
        .insert("skrills", toml_edit::value(entry));
    Ok(config.to_string())
}

/// Points the server `entry` at `skrills_bin`, keeping its other keys and the
/// comments around the command.
fn set_codex_mcp_command(entry: &mut toml_edit::Item, skrills_bin: &Path) -> Result<()> {
    let entry = entry
        .as_table_like_mut()
        .ok_or_else(|| anyhow!("`mcp_servers.skrills` is not a table; edit it by hand"))?;
    let mut command = toml_edit::Value::from(skrills_bin.display().to_string());
    match entry.get_mut("command").and_then(|c| c.as_value_mut()) {
        Some(current) => {
            *command.decor_mut() = current.decor().clone();
            *current = command;
        }
        None => {
            entry.insert("command", toml_edit::value(command));
        }
    }
    Ok(())
}

/// The keys of the table a config.toml line opens, however it is quoted,
/// spaced or commented; `None` for a line that is no header.
fn header_keys(line: &str) -> Option<Vec<String>> {
    if !line.trim_start().starts_with('[') {
        return None;
    }
    let mut keys = Vec::new();
    let mut value = toml::Value::Table(toml::from_str(line).ok()?);
    while let toml::Value::Table(table) = value {
        let Some((key, inner)) = table.into_iter().next() else {
            break;
        };
        keys.push(key);
        value = inner;
    }
    Some(keys)
}

/// Removes `mcp_servers.skrills` (with its sub-tables and the comment setup
/// writes above it) from a config.toml body.
///
/// Returns `None` when it is absent.
fn remove_codex_mcp_table(content: &str) -> Option<String> {
    let mut config: toml_edit::DocumentMut = content.parse().ok()?;
    config
        .get_mut("mcp_servers")?
        .as_table_like_mut()?
        .remove("skrills")?;
    let without = config.to_string();

    // `toml_edit` drops the comments above a table with it, and those may be
    // about something else. Cutting the lines keeps them, wherever that
    // removes exactly the same settings.
    let settings = |text: &str| toml::from_str::<toml::Table>(text).ok();
    Some(
        cut_codex_mcp_lines(content)
            .filter(|cut| settings(cut) == settings(&without))
            .unwrap_or(without),
    )
}

/// The line-based removal behind [`remove_codex_mcp_table`]: cuts from the
/// first skrills header to the next header that is not one of its sub-tables.
fn cut_codex_mcp_lines(content: &str) -> Option<String> {
    let lines: Vec<&str> = content.lines().collect();
    let is_skrills =
        |keys: &Vec<String>| keys.starts_with(&["mcp_servers".into(), "skrills".into()]);
    let start = lines
        .iter()
        .position(|l| header_keys(l).is_some_and(|keys| is_skrills(&keys)))?;
    let mut end = lines[start + 1..]
        .iter()
        .position(|l| header_keys(l).is_some_and(|keys| !is_skrills(&keys)))
        .map_or(lines.len(), |offset| start + 1 + offset);
    // Comments and blank lines just before the next table describe it.
    while end > start + 1 {
        let line = lines[end - 1].trim();
        if !(line.is_empty() || line.starts_with('#')) {
            break;
        }
        end -= 1;
    }

    let mut cut_from = start;
    if cut_from > 0 && lines[cut_from - 1].trim() == CODEX_MCP_COMMENT {
        cut_from -= 1;
    }
    while cut_from > 0 && lines[cut_from - 1].trim().is_empty() {
        cut_from -= 1;
    }

    let mut kept: Vec<&str> = lines[..cut_from].to_vec();
    let rest = &lines[end..];
    let rest_start = rest.iter().position(|l| !l.trim().is_empty());
    if let Some(offset) = rest_start {
        if !kept.is_empty() {
            kept.push("");
        }
        kept.extend_from_slice(&rest[offset..]);
    }
    let body = kept.join("\n");
    let body = body.trim_end();
    Some(if body.is_empty() {
        String::new()
    } else {
        format!("{body}\n")
    })
}

/// Sets up GitHub Copilot integration.
fn setup_copilot(bin_dir: &Path, current_exe: &Path, replace: bool) -> Result<()> {
    let base_dir = Client::Copilot.base_dir()?;
    fs::create_dir_all(&base_dir).context("Failed to create copilot directory")?;
    let target_bin = install_binary(bin_dir, current_exe)?;

    register_copilot_mcp(&base_dir, &target_bin, replace)?;

    // Create skills directory if needed
    let skills_dir = base_dir.join("skills");
    if !skills_dir.exists() {
        fs::create_dir_all(&skills_dir)?;
        println!("  Created skills directory: {}", skills_dir.display());
    }

    Ok(())
}

/// Sets up Cursor IDE integration.
fn setup_cursor(bin_dir: &Path, current_exe: &Path, replace: bool) -> Result<()> {
    let base_dir = Client::Cursor.base_dir()?;
    fs::create_dir_all(&base_dir).context("Failed to create .cursor directory")?;
    let target_bin = install_binary(bin_dir, current_exe)?;
    register_cursor_mcp(&base_dir, &target_bin, replace)
}

/// Registers `skrills` MCP server in Cursor's mcp.json.
fn register_cursor_mcp(base_dir: &Path, skrills_bin: &Path, replace: bool) -> Result<()> {
    register_json_mcp(
        &base_dir.join("mcp.json"),
        stdio_entry(skrills_bin),
        replace,
    )
}

/// Registers `skrills` MCP server in Copilot's mcp-config.json, with the entry
/// sync writes there.
fn register_copilot_mcp(base_dir: &Path, skrills_bin: &Path, replace: bool) -> Result<()> {
    let entry = copilot_server_entry(&McpServer {
        name: "skrills".to_string(),
        transport: Default::default(),
        command: skrills_bin.display().to_string(),
        args: vec!["serve".to_string()],
        env: Default::default(),
        url: None,
        headers: None,
        enabled: true,
        allowed_tools: Vec::new(),
        disabled_tools: Vec::new(),
    });
    register_json_mcp(&copilot_mcp_config_path(base_dir), entry, replace)?;
    remove_legacy_copilot_entry(base_dir);
    Ok(())
}

/// The file older releases registered Copilot in, which Copilot CLI never
/// reads.
fn legacy_copilot_config(base_dir: &Path) -> PathBuf {
    base_dir.join("mcp_servers.json")
}

/// Clears what an older release left in [`legacy_copilot_config`]. Nothing
/// reads that file, so a failure is worth a warning and no more.
fn remove_legacy_copilot_entry(base_dir: &Path) {
    if let Err(e) = unregister_json_mcp(&legacy_copilot_config(base_dir)) {
        println!("  Warning: could not clear an old skrills registration: {e:#}");
    }
}

/// Whether the `[features]` table already sets `skills = true`, in any of the
/// forms TOML allows (table, dotted key or inline table).
fn codex_skills_feature_on(table: &toml::Table) -> bool {
    table
        .get("features")
        .and_then(|f| f.get("skills"))
        .and_then(|v| v.as_bool())
        == Some(true)
}

/// Whether a `[features]`-table line assigns the `skills` key itself, not a
/// key that merely starts with `skills` such as `skills_dir`.
fn is_skills_key_line(line: &str) -> bool {
    let Some((key, _)) = line.split_once('=') else {
        return false;
    };
    let key = key.trim().trim_matches('"').trim_matches('\'');
    key == "skills"
}

/// Ensure the experimental Codex skills feature flag is enabled in `config.toml`.
///
/// Codex loads skills only when `[features] skills = true` is set. The file is
/// left untouched when the flag is already on, and an edit that would leave a
/// file Codex cannot parse is refused with an error instead of written.
pub fn ensure_codex_skills_feature_enabled(config_path: &Path) -> Result<()> {
    let content = if config_path.exists() {
        fs::read_to_string(config_path)?
    } else {
        String::new()
    };

    let original: Option<toml::Table> = toml::from_str(&content).ok();
    if original.as_ref().is_some_and(codex_skills_feature_on) {
        return Ok(());
    }

    let input_lines: Vec<&str> = content.lines().collect();
    let mut out: Vec<String> = Vec::with_capacity(input_lines.len() + 4);
    let mut found_features = false;

    let mut i = 0usize;
    while i < input_lines.len() {
        let line = input_lines[i];
        if line.trim() == "[features]" {
            found_features = true;
            out.push(line.to_string());
            i += 1;

            let mut saw_skills = false;
            while i < input_lines.len() && !is_toml_header(input_lines[i]) {
                let cur = input_lines[i];
                if is_skills_key_line(cur) {
                    saw_skills = true;
                    out.push("skills = true".to_string());
                } else {
                    out.push(cur.to_string());
                }
                i += 1;
            }

            if !saw_skills {
                // Keep the flag next to the header rather than after any
                // trailing blank lines that separate the next table.
                let insert_at = out
                    .iter()
                    .rposition(|l| !l.trim().is_empty())
                    .map_or(out.len(), |idx| idx + 1);
                out.insert(insert_at, "skills = true".to_string());
            }
            continue;
        }

        out.push(line.to_string());
        i += 1;
    }

    if !found_features {
        if out.last().is_some_and(|l| !l.trim().is_empty()) {
            out.push(String::new());
        }
        out.push("[features]".to_string());
        out.push("skills = true".to_string());
    }

    let updated = out.join("\n") + "\n";
    let parsed: toml::Table = toml::from_str(&updated).map_err(|e| {
        anyhow!(
            "could not enable `[features] skills = true` in {} without breaking it ({}); \
             add it by hand",
            config_path.display(),
            describe_toml_error(e.message(), e.span(), &updated)
        )
    })?;
    if !codex_skills_feature_on(&parsed) {
        return Err(anyhow!(
            "could not enable `[features] skills = true` in {}; add it by hand",
            config_path.display()
        ));
    }

    write_user_file(config_path, &updated)?;
    // Logged rather than printed: this also runs under the MCP stdio
    // transport, where anything on stdout corrupts the JSON-RPC stream.
    tracing::debug!(
        target: "skrills::setup",
        path = %config_path.display(),
        "Enabled Codex experimental skills feature"
    );
    Ok(())
}

/// Copies binary to ~/.cargo/bin for consistency with cargo install.
fn copy_to_cargo_bin(source_bin: &Path) -> Result<()> {
    let home = match dirs::home_dir() {
        Some(h) => h,
        None => return Ok(()), // Can't determine home, skip silently
    };

    let cargo_bin_dir = home.join(".cargo").join("bin");
    let cargo_bin = installed_binary_path(&cargo_bin_dir);

    // Skip if already the same path or cargo bin dir doesn't exist
    if same_file(source_bin, &cargo_bin) || !cargo_bin_dir.exists() {
        return Ok(());
    }

    // Try to copy, but don't fail if it doesn't work
    match replace_binary(source_bin, &cargo_bin) {
        Ok(()) => {
            println!("  Also installed binary to {}", cargo_bin.display());
        }
        Err(e) => {
            // Not fatal (e.g. the directory is read-only), but say so.
            println!(
                "  Note: could not update {} ({e}); it may be out of date",
                cargo_bin.display()
            );
        }
    }
    Ok(())
}

/// Syncs skills to the universal `~/.agents/skills` directory.
///
/// Runs the same skill sync as `skrills sync`, so only skills are copied,
/// never the rest of the mirror source such as credentials or session
/// transcripts.
fn sync_universal(config: &SetupConfig) -> Result<()> {
    let home = dirs::home_dir().ok_or_else(|| anyhow!("Cannot determine home directory"))?;
    let agent_skills = home.join(".agents/skills");

    // Determine mirror source (default: ~/.claude)
    let mirror_source = config
        .mirror_source
        .clone()
        .unwrap_or_else(|| home.join(".claude"));

    // Prevent mirroring if source doesn't exist
    if !mirror_source.exists() {
        println!(
            "  Warning: Mirror source {} does not exist, skipping universal sync",
            mirror_source.display()
        );
        return Ok(());
    }

    println!(
        "\nSyncing skills to universal directory: {}",
        agent_skills.display()
    );
    println!("Source: {}", mirror_source.display());

    let report = skrills_sync::sync_claude_skills_to_codex(
        &mirror_source,
        &home,
        config.include_marketplace,
        false,
    )?;
    for warning in &report.skills.warnings {
        println!("  Warning: {warning}");
    }
    for item in &report.skills.action_needed {
        println!("  Action needed: {item}");
    }
    let (unchanged, left_out): (Vec<_>, Vec<_>) = report
        .skills
        .skipped
        .iter()
        .partition(|reason| matches!(reason, SkipReason::Unchanged { .. }));
    for reason in &left_out {
        println!("  Skipped: {}", reason.description());
    }
    if !report.success {
        return Err(anyhow!(
            "some skills were not copied; see the warnings above"
        ));
    }
    println!(
        "  Sync complete: {} copied, {} unchanged, {} skipped",
        report.skills.written,
        unchanged.len(),
        left_out.len()
    );

    Ok(())
}

/// Uninstalls `skrills` configuration.
fn run_uninstall(config: &SetupConfig, claude: ClaudeCli) -> Result<()> {
    let mut failures = Vec::new();
    let clients = if config.clients.is_empty() {
        let mut found = Vec::new();
        for client in [
            Client::Claude,
            Client::Codex,
            Client::Copilot,
            Client::Cursor,
        ] {
            match has_traces(client) {
                Ok(true) => found.push(client),
                Ok(false) => {}
                Err(e) => failures.push(client_failure(client.as_str(), "uninstall", e)?),
            }
        }
        if found.is_empty() && failures.is_empty() {
            println!("No skrills configuration found to uninstall.");
            return Ok(());
        }
        found
    } else {
        config.clients.clone()
    };

    for client in clients {
        if let Err(e) = uninstall_client(client, config.yes, claude) {
            failures.push(client_failure(client.as_str(), "uninstall", e)?);
        }
    }

    if failures.is_empty() {
        println!("\nUninstall complete!");
    }
    println!("Note: The skrills binary was not removed. To remove it:");
    println!("  rm $(which skrills)");
    println!("\nTo also remove universal skills:");
    println!("  rm -rf ~/.agents/skills");

    all_succeeded("uninstall", &failures)
}

/// Whether uninstall has a registration to remove for `client`, counting the
/// ones only older releases or an interrupted setup leave.
fn has_traces(client: Client) -> Result<bool> {
    let base_dir = client.base_dir()?;
    Ok(is_setup(client)?
        || match client {
            Client::Claude => claude_backup_path(&base_dir.with_file_name(".claude.json")).exists(),
            Client::Copilot => json_skrills_entry(&legacy_copilot_config(&base_dir))?.is_some(),
            Client::Codex | Client::Cursor => false,
        })
}

fn uninstall_client(client: Client, yes: bool, claude: ClaudeCli) -> Result<()> {
    let name = client.as_str();
    if !yes {
        let proceed = Confirm::new(&format!("Uninstall {name} configuration?"))
            .with_default(false)
            .prompt()?;
        if !proceed {
            println!("Skipping {name} uninstall");
            return Ok(());
        }
    }

    println!("\nUninstalling {name} configuration...");
    match client {
        Client::Claude => uninstall_claude_with(claude)?,
        Client::Codex => uninstall_codex()?,
        Client::Copilot => uninstall_copilot()?,
        Client::Cursor => uninstall_cursor()?,
    }
    println!("{name} uninstalled");
    Ok(())
}

/// Uninstalls Claude Code configuration.
fn uninstall_claude_with(claude: ClaudeCli) -> Result<()> {
    let home = dirs::home_dir().ok_or_else(|| anyhow!("Cannot determine home directory"))?;
    let base_dir = home.join(".claude");

    // Remove the hook older releases installed.
    let hook_path = base_dir.join("hooks/prompt.on_user_prompt_submit");
    if hook_path.exists() {
        fs::remove_file(&hook_path)?;
        println!("  Removed hook: {}", hook_path.display());
    }

    // Remove the fallback registration in ~/.claude/.mcp.json.
    unregister_json_mcp(&base_dir.join(".mcp.json"))?;

    // Remove the user-scope registration `claude mcp add --scope user` made.
    let config = home.join(".claude.json");
    remove_claude_backup(&config)?;
    if json_skrills_entry(&config)?.is_some() {
        let args: [&OsStr; 5] = [
            "mcp".as_ref(),
            "remove".as_ref(),
            "--scope".as_ref(),
            "user".as_ref(),
            "skrills".as_ref(),
        ];
        let reason = match claude(&args, None) {
            Ok(outcome) if outcome.success => {
                println!("  Removed MCP registration with 'claude mcp remove --scope user'");
                return Ok(());
            }
            Ok(outcome) => format!("'claude mcp remove' failed: {}", outcome.stderr),
            Err(e) => format!("'claude' command not available: {e}"),
        };
        return Err(anyhow!(
            "still registered in {} ({reason}); run `claude mcp remove --scope user skrills`",
            config.display()
        ));
    }
    Ok(())
}

/// Removes the text between `start_marker` and the first `end_marker` after
/// it, markers included. Returns `None` when the pair is absent or the end
/// marker does not follow the start.
pub(crate) fn remove_marked_section(
    content: &str,
    start_marker: &str,
    end_marker: &str,
) -> Option<String> {
    let start = content.find(start_marker)?;
    let end = content[start..].find(end_marker)? + start + end_marker.len();
    let before = content[..start].trim_end();
    let after = content[end..].trim_start();
    Some(match (before.is_empty(), after.is_empty()) {
        (true, _) => after.to_string(),
        (false, true) => before.to_string(),
        (false, false) => format!("{before}\n\n{after}"),
    })
}

/// Uninstalls Codex configuration.
fn uninstall_codex() -> Result<()> {
    use skrills_sync::{
        AGENTS_AGENT_SECTION_END, AGENTS_AGENT_SECTION_START, AGENTS_SECTION_END,
        AGENTS_SECTION_START,
    };

    let home = dirs::home_dir().ok_or_else(|| anyhow!("Cannot determine home directory"))?;
    let base_dir = home.join(".codex");

    // Remove the sections `skrills sync-agents` writes into AGENTS.md, plus
    // the marker pair older releases used.
    let agents_path = base_dir.join("AGENTS.md");
    if let Some(content) = read_if_present(&agents_path)? {
        let mut updated = content.clone();
        for (start, end) in [
            (AGENTS_SECTION_START, AGENTS_SECTION_END),
            (AGENTS_AGENT_SECTION_START, AGENTS_AGENT_SECTION_END),
            (
                "<!-- skrills-integration-start -->",
                "<!-- skrills-integration-end -->",
            ),
        ] {
            if let Some(next) = remove_marked_section(&updated, start, end) {
                updated = next;
            }
        }
        if updated != content {
            if updated.trim().is_empty() {
                fs::remove_file(&agents_path)?;
                println!("  Removed AGENTS.md: {}", agents_path.display());
            } else {
                write_user_file(&agents_path, &format!("{}\n", updated.trim_end()))?;
                println!(
                    "  Removed skrills sections from AGENTS.md: {}",
                    agents_path.display()
                );
            }
        }
    }

    // Remove MCP server registration from config.toml
    let config_path = base_dir.join("config.toml");
    let (content, _) = read_codex_config(&config_path)?;
    if let Some(new_content) = remove_codex_mcp_table(&content) {
        if new_content.trim().is_empty() {
            fs::remove_file(&config_path)?;
            println!("  Removed config.toml: {}", config_path.display());
        } else {
            write_user_file(&config_path, &new_content)?;
            println!(
                "  Removed skrills MCP server from config.toml: {}",
                config_path.display()
            );
        }
    }

    Ok(())
}

/// Uninstalls Copilot configuration.
fn uninstall_copilot() -> Result<()> {
    let base_dir = Client::Copilot.base_dir()?;
    unregister_json_mcp(&copilot_mcp_config_path(&base_dir))?;
    unregister_json_mcp(&legacy_copilot_config(&base_dir))
}

/// Uninstalls Cursor configuration.
fn uninstall_cursor() -> Result<()> {
    unregister_json_mcp(&Client::Cursor.base_dir()?.join("mcp.json"))
}

/// Prints next steps for the clients that are set up.
fn print_next_steps(clients: &[Client], universal: bool) {
    if clients.is_empty() {
        return;
    }
    println!("\nNext steps:");

    for client in clients {
        match client {
            Client::Claude => {
                println!("\n  Claude Code:");
                println!("    - Restart Claude Code to load the MCP server");
                println!("    - Use 'skrills sync' to sync skills to Codex");
                println!("    - Use 'skrills validate' to check skill structure");
            }
            Client::Codex => {
                println!("\n  Codex:");
                println!("    - MCP server registered in ~/.codex/config.toml");
                println!("    - Use 'skrills sync' to sync skills from Claude");
                println!("    - Use 'skrills validate' to check skill structure");
            }
            Client::Copilot => {
                println!("\n  GitHub Copilot:");
                println!("    - MCP server registered in mcp-config.json");
                println!("    - Use 'skrills sync' to sync skills from Claude");
                println!("    - Use 'skrills validate --target copilot' to check structure");
            }
            Client::Cursor => {
                println!("\n  Cursor:");
                println!("    - MCP server registered in mcp.json");
                println!("    - Use 'skrills sync' to sync skills from Claude");
                println!("    - Use 'skrills validate' to check structure");
            }
        }
    }

    if universal {
        println!("\n  Universal Skills:");
        println!("    - Skills synced to ~/.agents/skills");
        println!("    - Run 'skrills sync' to update mirrored skills");
    }
}

#[cfg(test)]
mod tests;
