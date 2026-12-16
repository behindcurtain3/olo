//! A preview stays with the daemon. Only its operator can approve it.
//! The private terminal uses a separate connection and never enters an RPC.
use super::{local_caller, print_human, unix_rpc};
use olo_armada_proto::{
    CliKind, Request, ResponseData, RpcEnvelope, RpcReply, ServerPush, UserIdentity, WIRE_LEVEL,
    account_login::{self as login, Kind},
    ports,
    presence::{PRESENT_HEADER, PresenceVia, Presenting},
    provider_accounts::{Action, Command, Mode, Preview, REVISION, Reading, Snapshot},
};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, IsTerminal, Read, Write},
    os::{
        fd::{AsFd, AsRawFd},
        unix::{fs::MetadataExt, net::UnixStream},
    },
    path::Path,
    time::Duration,
};

pub(super) const HELP: &str = "\
  oa provider list [--json]                    Show all programs, sign-in modes, accounts and quota
  oa provider mode PROGRAM direct|token_pool|account_pool
  oa provider mode PROGRAM --clear-pin OPERATION TREE/HANDLE
  oa provider account add PROGRAM             Sign in on a private terminal (Ctrl+] cancels)
  oa provider account change PROGRAM ACCOUNT  Preview a change to the listed account ID
  oa provider account stop-now PROGRAM [--confirm]
  oa provider account retry PROGRAM [CHANGE_ID]
  oa provider confirm PROGRAM OPERATION       Approve the exact preview once
     PROGRAM is codex, claude or agy. Codex and Claude can return to token_pool.
     Antigravity can return to direct. Preview mode, change or stop-now before confirming.
     Stop-now --confirm asks at the terminal. A cleared pin needs a new mode preview.";

type Error = (&'static str, &'static str);
type Result<T> = std::result::Result<T, Error>;
const UNSUPPORTED: Error = ("unsupported", "This daemon does not support this Account Pool request.");
const UNCERTAIN: Error = ("unverified", "Armada could not verify the reply. Check oa provider list before trying again.");
const USAGE: Error = ("usage", HELP);
const TERMINAL: Error = ("terminal", "Use a private terminal for input and standard error.");

pub(super) fn run(args: &[String], json: bool) -> i32 {
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    match execute(&args, json) {
        Ok(()) => 0,
        Err((code, message)) => {
            if json {
                println!("{}", serde_json::to_string(&RpcReply::err(1, code, message)).unwrap());
            } else {
                eprintln!("{message}");
            }
            if code == "usage" { 2 } else { 1 }
        }
    }
}

fn ask(sock: &Path, request: Request) -> Result<RpcReply> {
    let env = RpcEnvelope { id: 1, caller: local_caller(), request };
    let reply = unix_rpc(sock, &env).map_err(|_| UNCERTAIN)?;
    if reply.id != env.id && reply.error_code.as_deref() != Some("invalid_json") {
        return Err(UNCERTAIN);
    }
    if reply.ok && reply.error.is_none() && reply.error_code.is_none() {
        return Ok(reply);
    }
    // Do not copy arbitrary diagnostics from older peers into command output.
    Err(match reply.error_code.as_deref() {
        Some("invalid_json" | "unsupported") => UNSUPPORTED,
        Some("denied" | "forbidden") => ("denied", "Only a verified operator can manage accounts."),
        Some("busy") => ("busy", "This program is busy. Check oa provider list."),
        Some("incomplete") => ("incomplete", "Resolve the conflicts and check the required sign-ins."),
        Some("changed") => ("changed", "The preview is no longer valid. Request a new one."),
        Some("retry") => ("retry", "Check oa provider list before retrying the operation."),
        _ => UNCERTAIN,
    })
}

fn list(sock: &Path) -> Result<Snapshot> {
    match ask(sock, Request::ProviderAccounts(Command::List { revision: REVISION }))?.data {
        Some(ResponseData::ProviderAccounts(view)) if view.revision == REVISION => Ok(view),
        _ => Err(UNSUPPORTED),
    }
}

// Host Setup has already shown the account, program and recipe. Never replace a copy
// installed since inspection. A lost reply must not repeat the install.
fn host_program(sock: &Path, args: &[&str]) -> Result<()> {
    use olo_armada_proto::programs::{self, Action, Step};
    let Some(ResponseData::Providers(rows)) = ask(sock, Request::ProviderList)?.data else { return Err(UNCERTAIN) };
    let verify = |status: programs::Status| -> Result<programs::Status> {
        let target = status.target;
        let check = programs::Request { target: target.clone(), action: Action::Read };
        match ask(sock, Request::AgentProgram(Box::new(check)))?.data {
            Some(ResponseData::AgentProgram(reply)) if reply.status.target == target => Ok(reply.status),
            _ => Err(UNCERTAIN),
        }
    };
    if args == ["inspect-programs"] {
        for row in rows {
            if let Some(status) = row.program
                && status.target.installed.is_some()
                && verify(status)?.version.is_some()
            {
                println!("{}", row.cli.as_str());
            }
        }
        return Ok(());
    }
    let ["setup-program", name, account, revision] = args else { return Err(USAGE) };
    let cli = CliKind::parse(name).ok_or(USAGE)?;
    let status = rows.into_iter().find(|r| r.cli == cli).and_then(|r| r.program).ok_or(("unsupported", "Update the host service to set up agent programs."))?;
    let target = status.target.clone();
    if target.user != *account || target.cli != cli || target.recipe != programs::REVISION || target.recipe.to_string() != *revision {
        return Err(UNCERTAIN);
    }
    let status = verify(status)?;
    if status.version.is_some() {
        return Ok(());
    }
    if status.issue.is_some() || target.installed.is_some() || status.custom {
        return Err(("program", "Check this program and its prerequisites in Providers."));
    }
    let request = |action| {
        let cmd = programs::Request { target: target.clone(), action };
        match ask(sock, Request::AgentProgram(Box::new(cmd)))?.data {
            Some(ResponseData::AgentProgram(editor)) if editor.status.target.host == target.host && editor.status.target.user == target.user && editor.status.target.cli == cli => {
                editor.status.operation.ok_or(UNCERTAIN)
            }
            _ => Err(UNCERTAIN),
        }
    };
    let mut op = request(Action::Install)?;
    let end = std::time::Instant::now() + Duration::from_secs(400);
    while op.step.active() {
        if std::time::Instant::now() >= end {
            return Err(UNCERTAIN);
        }
        std::thread::sleep(Duration::from_millis(500));
        let next = request(Action::Status(op.id.clone()))?;
        if op.id != next.id {
            return Err(UNCERTAIN);
        }
        if op.step != next.step {
            println!("{} {:?}", cli.display_name(), next.step);
        }
        op = next;
    }
    if op.step == Step::Done { Ok(()) } else { Err(("program", "Setup stopped. Check the program in Providers.")) }
}

fn execute(args: &[&str], json: bool) -> Result<()> {
    let path = crate::server::client_socket_path().map_err(|_| UNCERTAIN)?;
    let sock = &path;
    if matches!(args, ["inspect-programs"] | ["setup-program", ..]) {
        return host_program(sock, args);
    }
    if args == ["list"] {
        let reply = ask(sock, Request::ProviderList)?;
        let Some(ResponseData::Providers(programs)) = &reply.data else { return Err(UNCERTAIN) };
        let view = match list(sock) {
            Ok(snapshot) => Some(snapshot),
            Err(UNSUPPORTED) => None,
            Err(err) => return Err(err),
        };
        if json {
            let mut value = serde_json::to_value(&reply).map_err(|_| UNCERTAIN)?;
            if let Some(view) = view {
                value["account_pool"] = serde_json::to_value(view).map_err(|_| UNCERTAIN)?;
            }
            println!("{}", serde_json::to_string_pretty(&value).unwrap());
        } else {
            for program in programs {
                if let Some(row) = view.as_ref().and_then(|v| v.programs.iter().find(|r| r.cli == program.cli))
                    && (row.mode == Some(Mode::AccountPool) || row.reason.is_some())
                {
                    show_accounts(row);
                } else {
                    print_human(&ResponseData::Providers(vec![program.clone()]), false, false, None);
                }
            }
        }
        return Ok(());
    }
    let program = match args {
        ["mode" | "confirm", program, ..] | ["account", _, program, ..] => program,
        _ => return Err(USAGE),
    };
    let cli = CliKind::parse(program).filter(|k| matches!(k, CliKind::Claude | CliKind::Codex | CliKind::Antigravity)).ok_or(USAGE)?;
    let revision = REVISION;
    let command = match args {
        ["mode", _, mode] => {
            let target = match *mode {
                "direct" => Mode::Direct,
                "token_pool" => Mode::TokenPool,
                "account_pool" => Mode::AccountPool,
                _ => return Err(USAGE),
            };
            Command::Mode { revision, cli, target }
        }
        ["mode", _, "--clear-pin", id, agent] => {
            let (tree, handle) = agent.split_once('/').filter(|(t, h)| !t.is_empty() && !h.is_empty() && !h.contains('/')).ok_or(USAGE)?;
            Command::ClearPin { revision, cli, operation: id.to_string(), tree: tree.into(), handle: handle.into() }
        }
        ["confirm", _, id] if !id.is_empty() => Command::Confirm { revision, cli, operation: id.to_string(), consent: true },
        ["account", "change", _, account] if !account.is_empty() && !account.starts_with('-') => Command::Change { revision, cli, account: account.to_string() },
        ["account", "stop-now", _] | ["account", "stop-now", _, "--confirm"] => Command::StopNow { revision, cli },
        ["account", "retry", _, rest @ ..] => {
            let operation = match rest {
                [] => list(sock)?
                    .programs
                    .into_iter()
                    .find(|p| p.cli == cli && p.actions.iter().any(|a| matches!(a, Action::Retry)))
                    .and_then(|p| p.change_id)
                    .ok_or(("changed", "There is no pending change to retry."))?,
                [id] if !id.is_empty() => id.to_string(),
                _ => return Err(USAGE),
            };
            Command::Retry { revision, cli, operation }
        }
        ["account", "add", _] => return add(sock, cli, json),
        _ => return Err(USAGE),
    };
    let prompt = matches!(args, ["account", "stop-now", _, "--confirm"]);
    if prompt && (json || !io::stdin().is_terminal() || !io::stdout().is_terminal() || !io::stderr().is_terminal()) {
        return Err(TERMINAL);
    }
    let clearing = matches!(command, Command::ClearPin { .. });
    let matches_preview = |p: &Preview| {
        if p.cli != cli || p.revision != REVISION || p.operation.is_empty() {
            return false;
        }
        match (&command, p.action) {
            (Command::Mode { target, .. }, Action::Mode) => p.target == Some(*target),
            (Command::Change { account, .. }, Action::Change) => p.next_account.as_ref() == Some(account),
            (Command::StopNow { .. }, Action::StopNow) => true,
            _ => false,
        }
    };
    let reply = ask(sock, Request::ProviderAccounts(command.clone()))?;
    match &reply.data {
        Some(ResponseData::ProviderPreview(p)) if matches_preview(p) => {
            if !json {
                show_preview(p);
            }
            if prompt {
                eprint!("Stop now with {}? Type yes to stop. ", missing(p));
                let mut answer = String::new();
                if io::stdin().read_line(&mut answer).is_err() || answer.trim() != "yes" {
                    return Err(("cancelled", "No stop requested."));
                }
                return execute(&["confirm", cli.as_str(), &p.operation], false);
            }
        }
        Some(ResponseData::Ok) if matches!(command, Command::ClearPin { .. } | Command::Confirm { .. } | Command::Retry { .. }) => {
            if !json {
                if clearing {
                    println!("Pin cleared. Preview the mode change again.");
                } else {
                    println!("Request accepted. Check oa provider list for progress.");
                }
            }
        }
        _ => return Err(UNCERTAIN),
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&reply).unwrap());
    }
    Ok(())
}

fn missing(p: &Preview) -> String {
    let noun = if p.missing == 1 { "handoff" } else { "handoffs" };
    format!("{} missing {noun}", p.missing)
}

fn show_preview(p: &Preview) {
    let program = p.cli.as_str();
    let what = match p.action {
        Action::Mode => format!("Change sign-in mode to {}", word(&p.target)),
        Action::StopNow => format!("Stop now, {}", missing(p)),
        _ => format!("Change account to {}", p.next_account.as_deref().unwrap_or_default()),
    };
    println!("{program} · {what} · generation {}", p.generation);
    for r in &p.affected {
        print!("  {}/{}   {}", r.tree, r.handle, if r.running { "running" } else { "stopped" });
        if !r.jobs.is_empty() {
            print!("   jobs {}", r.jobs.join(", "));
        }
        for problem in &r.conflicts {
            print!("   {}", word(problem));
        }
        println!();
    }
    if !matches!(p.action, Action::StopNow) {
        println!("Armada saves affected transcripts for fresh sessions. The new account can read them.");
    }
    if matches!(p.action, Action::Mode) && p.affected.iter().any(|row| !row.conflicts.is_empty()) {
        println!("Resolve the conflicts and request a new preview. To clear one pin, run oa provider mode {program} --clear-pin {} TREE/HANDLE", p.operation);
    } else {
        println!("To approve, run oa provider confirm {program} {}", p.operation);
    }
}

fn word(value: &impl serde::Serialize) -> String {
    let v = serde_json::to_value(value).unwrap_or_default();
    let text = v.as_str().or_else(|| v.get("ownership").and_then(serde_json::Value::as_str));
    text.unwrap_or("unknown").replace('_', " ")
}

fn time(ms: i64) -> String {
    let seconds = ms.div_euclid(1000);
    let mut at = std::mem::MaybeUninit::uninit();
    // SAFETY: gmtime_r writes one tm on success.
    let t = unsafe {
        if libc::gmtime_r(&seconds, at.as_mut_ptr()).is_null() {
            return "unknown".into();
        }
        at.assume_init()
    };
    format!("{:04}-{:02}-{:02} {:02}:{:02} UTC", t.tm_year + 1900, t.tm_mon + 1, t.tm_mday, t.tm_hour, t.tm_min)
}

fn show_accounts(row: &olo_armada_proto::provider_accounts::Program) {
    let mode = if row.mode == Some(Mode::AccountPool) { "Account Pool" } else { "Sign-in mode" };
    println!("{} · {mode} · {}   projects {}   runs {}   jobs {}", row.cli.as_str(), word(&row.phase), row.counts.projects, row.counts.runs, row.counts.jobs);
    if let Some(reason) = row.reason {
        println!("  {}", word(&reason));
    }
    if let Some(id) = &row.change_id {
        println!("  Change {id}   {} paused, {} missing", row.counts.paused, row.counts.missing);
    }
    if let Some(at) = row.wake {
        println!("  Next check for {} at {}", row.next_account.as_deref().unwrap_or("an eligible account"), time(at));
    }
    if !row.actions.is_empty() {
        let actions: Vec<_> = row
            .actions
            .iter()
            .map(|a| match a {
                Action::Mode => "mode",
                Action::Add => "account add",
                Action::Change => "account change",
                Action::StopNow => "account stop-now",
                Action::Retry => "account retry",
            })
            .collect();
        println!("  Available actions   {}", actions.join(", "));
    }
    for account in &row.accounts {
        let reading = match account.reading {
            Reading::Current => "Current",
            Reading::LastSession => "Last session",
            Reading::Conflict => "Conflicting readings",
            Reading::Unavailable => "Quota unavailable",
        };
        print!("  {}", account.id);
        if let Some(label) = &account.label {
            print!("   {label}");
        }
        println!("   {}   {reading}", word(&account.eligibility));
        for w in &account.windows {
            print!("    {} {}   {}% left   {} at {}", w.bucket, word(&w.period), w.remaining, word(&w.source), time(w.observed));
            if let Some(reset) = w.reset {
                print!("   reset {}", time(reset));
            }
            println!();
        }
    }
}

struct Terminal {
    input: File,
    output: File,
    saved: libc::termios,
}

impl Drop for Terminal {
    fn drop(&mut self) {
        // SAFETY: saved came from this descriptor. Discard any pending private input.
        unsafe {
            libc::tcsetattr(self.input.as_raw_fd(), libc::TCSAFLUSH, &self.saved);
        }
    }
}

impl Terminal {
    fn open() -> io::Result<Self> {
        let input = File::from(io::stdin().as_fd().try_clone_to_owned()?);
        let output = File::from(io::stderr().as_fd().try_clone_to_owned()?);
        if !input.is_terminal() || !output.is_terminal() || input.metadata()?.rdev() != output.metadata()?.rdev() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        // SAFETY: tcgetattr initializes saved on success. raw is a local copy.
        let saved = unsafe {
            let mut saved = std::mem::MaybeUninit::uninit();
            if libc::tcgetattr(input.as_raw_fd(), saved.as_mut_ptr()) != 0 {
                return Err(io::Error::last_os_error());
            }
            let saved = saved.assume_init();
            let mut raw = saved;
            libc::cfmakeraw(&mut raw);
            if libc::tcsetattr(input.as_raw_fd(), libc::TCSAFLUSH, &raw) != 0 {
                return Err(io::Error::last_os_error());
            }
            saved
        };
        Ok(Self { input, output, saved })
    }

    fn size(&self) -> io::Result<[u8; 4]> {
        let mut size = libc::winsize { ws_col: 0, ws_row: 0, ws_xpixel: 0, ws_ypixel: 0 };
        // SAFETY: the terminal is open and size holds one winsize.
        if unsafe { libc::ioctl(self.input.as_raw_fd(), libc::TIOCGWINSZ, &mut size) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let [a, b] = size.ws_col.to_be_bytes();
        let [c, d] = size.ws_row.to_be_bytes();
        Ok([a, b, c, d])
    }

    fn agree(&mut self, prompt: &str) -> io::Result<bool> {
        // Never accept text pasted into the provider as consent to save.
        // SAFETY: input is a live terminal.
        if unsafe { libc::tcflush(self.input.as_raw_fd(), libc::TCIFLUSH) } != 0 {
            return Err(io::Error::last_os_error());
        }
        write!(self.output, "\r\n{prompt} [y/N] ")?;
        let mut byte = [0];
        self.input.read_exact(&mut byte)?;
        self.output.write_all(b"\r\n")?;
        Ok(matches!(byte[0], b'y' | b'Y'))
    }
}

fn add(sock: &Path, cli: CliKind, json: bool) -> Result<()> {
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Err(TERMINAL);
    }
    let user = local_caller().user.ok_or(UNSUPPORTED)?;
    let view = list(sock)?;
    if !view.programs.iter().any(|p| p.cli == cli && p.actions.iter().any(|a| matches!(a, Action::Add))) {
        return Err(("unavailable", "Check this program’s sign-in mode and available actions in oa provider list."));
    }
    let mut tty = Terminal::open().map_err(|_| TERMINAL)?;
    let result = loop {
        let outcome = sign_in(sock, cli, &user, &mut tty).map_err(|_| ("disconnected", "The private terminal closed without confirming a save. Check oa provider list."))?;
        if outcome != Kind::NoAccount || !tty.agree("No account added. Try again?").map_err(|_| TERMINAL)? {
            break outcome;
        }
    };
    drop(tty);
    let (code, words) = match result {
        Kind::Added => ("added", "Account added."),
        Kind::AlreadyActive => ("active", "This account is already active."),
        Kind::InUse => ("in_use", "This sign-in is in use. Stop its writers before replacing it."),
        Kind::Cancel => ("cancelled", "Cancelled. No account added."),
        _ => ("no_account", "No account added."),
    };
    if result != Kind::Added {
        return Err((code, words));
    }
    if json {
        println!("{}", serde_json::json!({"ok":true,"result":code}));
    } else {
        println!("{words}");
    }
    Ok(())
}

fn open_login(sock: &Path, cli: CliKind, user: &UserIdentity) -> io::Result<(UnixStream, UnixStream)> {
    let within = Some(Duration::from_secs(10));
    let mut presence = UnixStream::connect(sock)?;
    presence.set_read_timeout(within)?;
    let p = Presenting {
        user: Some(user.clone()),
        via: Some(PresenceVia::Local),
        wire: WIRE_LEVEL,
        scoped_pty: true,
        ports: ports::Support { version: ports::VERSION, ..Default::default() },
        ..Default::default()
    };
    writeln!(presence, "{PRESENT_HEADER} {}", serde_json::to_string(&p)?)?;
    let mut reader = BufReader::new(presence);
    let ticket = loop {
        let mut line = String::new();
        if (&mut reader).take(1024 * 1024).read_line(&mut line)? == 0 || !line.ends_with('\n') {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if let ServerPush::Ports { ticket, .. } = serde_json::from_str(&line)? {
            break ticket;
        }
    };
    let open = login::Open { version: login::VERSION, user: user.clone(), ticket, program: cli };
    let mut connection = UnixStream::connect(sock)?;
    connection.set_read_timeout(within)?;
    connection.set_write_timeout(within)?;
    writeln!(connection, "{} {}", login::HEADER, serde_json::to_string(&open)?)?;
    Ok((reader.into_inner(), connection))
}

fn sign_in(sock: &Path, cli: CliKind, user: &UserIdentity, tty: &mut Terminal) -> io::Result<Kind> {
    let (mut presence, mut stream) = open_login(sock, cli, user)?;
    Kind::Start.send(&stream, &[])?;
    let (tag, key) = Kind::read(&stream)?;
    if tag != Kind::Key {
        return Err(io::ErrorKind::InvalidData.into());
    }
    loop {
        match relay(tty, &presence, &stream) {
            Ok(outcome) => return Ok(outcome),
            Err(e) if matches!(e.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe) => {}
            Err(e) => return Err(e),
        }
        drop((presence, stream));
        if !tty.agree("Connection lost. Reattach?")? {
            return Err(io::ErrorKind::NotConnected.into());
        }
        (presence, stream) = open_login(sock, cli, user)?;
        Kind::Attach.send(&stream, &key)?;
        let (tag, returned) = Kind::read(&stream)?;
        if tag != Kind::Key || returned != key {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
}

fn relay(tty: &mut Terminal, mut presence: &UnixStream, stream: &UnixStream) -> io::Result<Kind> {
    use Kind::*;
    let mut size = tty.size()?;
    Size.send(stream, &size)?;
    let mut cancelled = false;
    let mut active = true;
    loop {
        let mut fds = [stream.as_raw_fd(), presence.as_raw_fd(), if active { tty.input.as_raw_fd() } else { -1 }].map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 });
        // SAFETY: each nonnegative descriptor lives through poll.
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, -1) } < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if fds[0].revents != 0 {
            let (tag, bytes) = Kind::read(stream)?;
            let send = match tag {
                Output => {
                    tty.output.write_all(&bytes)?;
                    continue;
                }
                Added | InUse | AlreadyActive => return Ok(tag),
                NoAccount => return Ok(if cancelled { Cancel } else { NoAccount }),
                _ if cancelled => continue,
                Exited if tty.agree("The program exited. Close and save?")? => Close,
                SaveFailed if tty.agree("The sign-in was not saved. Retry save?")? => Retry,
                Standby if tty.agree("Replace the saved standby sign-in?")? => Confirm,
                Standby => Decline,
                Exited | SaveFailed => Cancel,
                _ => return Err(io::ErrorKind::InvalidData.into()),
            };
            active = false;
            cancelled = matches!(send, Decline | Cancel);
            send.send(stream, &[])?;
        } else if fds[1].revents != 0 {
            // Keep the ticket alive while ignoring unrelated presence updates.
            if presence.read(&mut [0; 8192])? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        } else if active && fds[2].revents != 0 {
            let next = tty.size()?;
            if next != size {
                Size.send(stream, &next)?;
                size = next;
            }
            let mut data = [0; login::MAX_BYTES];
            let n = tty.input.read(&mut data)?;
            if n == 0 || data[..n].contains(&0x1d) {
                cancelled = true;
                active = false;
                Cancel.send(stream, &[])?;
            } else {
                Input.send(stream, &data[..n])?;
            }
        }
    }
}
