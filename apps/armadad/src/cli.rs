//! `oa` — Agent & operator CLI for Olo Agent Armada (`olo-armadad`).
//!
//! Every subcommand supports `--json` and resolves live caller identity via
//! `olo-armadad` (never relying solely on a stale inherited env var).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use olo_armada_proto::{
    AgentManifest, AgentState, AgyLoginState, AuthLevel, BoardSection, CallerContext, CliKind, DEFAULT_HOST_USER, ENV_AGENT, ENV_SESSION, ENV_TREE, Effort, MessageEnvelope, Request, ResponseData,
    RpcEnvelope, RpcReply, ScreenFillDestination, TargetSelector, TreeManifest, UserIdentity, VaultFieldPayload, WaitState, new_id, now_ms,
};
use olo_armada_proto::activity::{ActivityKind, ActivitySort, ActivitySortBy, ActivityState};
use olo_screen_fill_wire::{Find as FillFind, REFUSED_EXIT as FILL_REFUSED, Refusal as FillRefusal, Report as FillReport};

use crate::provision::{format_authorized_key, setup_host};
use crate::quic_server::run_quic_bridge;
use olo_armada_proto::VaultShare;
use crate::server::{RpcFailure, default_socket_path, default_state_dir, run_daemon, unix_rpc, unix_rpc_tracked};
use crate::stdio_bridge::run_stdio_bridge;

const SCREEN_STOP_HELP: &str = "  oa screen stop SCREEN...
        For an agent, NAME means a screen in its current run. For a person, NAME means an account screen.
        For another run you may control, use the exact NAME@RUN from the first column of oa screen list
        (screen_id in JSON). The title can differ.
        If one stop fails, oa tries the rest. With -h or --help anywhere in the list, oa stops nothing.";

#[path = "provider_cmd.rs"]
mod provider_cmd;

fn help() -> String {
    HELP.replace("{RUNS_DAYS}", &olo_armada_core::temp::RUNS_DAYS.to_string()).replace("{SCREEN_STOP}", SCREEN_STOP_HELP).replace("{PROVIDERS}", provider_cmd::HELP)
}

const HELP: &str = "\
oa — Olo Agent Armada CLI (host daemon: olo-armadad)

USAGE:
  oa <COMMAND> [ARGS...] [--json]

AN AGENT'S RULES (there is no sandbox):
  - You run as the host's account and can do whatever it can.
  - You share that account with every other agent and with the daemon: leave theirs alone.
  - Never end a process by its name (pkill, killall): only ones you started, by their PID.
  - Keep to your own folders: your working directory, and your own in the daemon's state,
    where long messages and the files people send you are put (your rules name it; in
    Claude Code look there with Read, Glob and Grep), and your pins' pictures beside it;
    never another agent's, nor anything else of the daemon's state.
  - Your temporary folder is $TMPDIR (your own, in ~/tmp): never /tmp or /var/tmp.
  - When your harness refuses something you need, tell your lead with `oa tell` (none: the
    person you work for, in words): exactly what was refused and why you need it; then wait.
  - Never look for another way round a refusal: no other command, script, tool or agent to
    do what was refused.
    A command a refusal or `oa --help` names for what you may do is yours to use: that is no way round.

DAEMON & IDENTITY:
  oa status                                      Show daemon status, Token Pool switches, hold, projects & users
  oa whoami                                      Resolve live agent identity & fork status
  oa who TREE                                    The people connected now, and what each has in front of
                                                 them in TREE (an agent's terminal; typing in it or in its
                                                 message bar). An agent may ask too: to leave an agent alone
                                                 while a person is at its terminal, or to know nobody is
                                                 there to answer. A look, not a lock: people come and go,
                                                 and nobody is told as they do
  oa daemon start [--state-dir DIR] [--sock P]   Run olo-armadad in foreground
  oa daemon hold --until MS [--reason TEXT]      Hold daemon upgrades until epoch ms
  oa daemon unhold                               Clear daemon upgrade hold
  oa daemon setup-host [--user U] [--pubkey K] [--dry-run]
                                                 Provision olo-agent-armada user + systemd (no sudo)
  oa path-limits remove                          Take the folder limits (path_acl) `oa status` names
                                                 out of every stored manifest and kind (none is kept)
  oa temp                                        The account's temporary folder (~/tmp, every program's
                                                 TMPDIR, an agent's a folder of its own in it): its size
                                                 and what is removed from it, by age
  oa temp clean --days N                         From now on, remove files unused for N days from all
                                                 of ~/tmp (0 keeps it), and clean it now (an agent's own
                                                 folder is cleaned after {RUNS_DAYS} days whatever N is)

PROJECTS (every agent and terminal is in one; `oa` calls a project a tree, and TREE is its id):
  oa project list                                The host's projects: name, id, agents running, lead, folder.
                                                 To an agent its own; to a lead every one, with the lead
                                                 it may write to (oa tell TREE/LEAD), never another's folder
  oa project create NAME --folder DIR [--make-folder]
                                                 Make a project (a person's alone): its id is made from
                                                 its name; --make-folder makes a folder that isn't there
  oa project rename TREE NAME                    Rename a project
  oa project folder TREE DIR [--make-folder]     Give a project another folder (what runs stays where it is)

PERSISTENT AGENT TREE (a project by its manifest):
  The project's named lead can rename it, change its folder and apply its
  manifest with oa tree create FILE. Use oa tree export TREE --toml to
  start from the saved entries. The lead can edit every agent in that
  project, including itself. It can change the model, effort, flags, tags,
  Keep It Going and Auto Approve. It cannot grant a tool it lacks.
  A fork or another agent cannot apply the manifest. Ask a person to create
  a project, choose another lead, choose or import a conversation, turn on
  account connectors, change a sandbox or answer Yes to a reserved prompt.

  oa agent add TREE HANDLE replaces an existing entry and keeps its
  conversation. Repeat the options you want to keep. Without them the CLI
  defaults to Claude and the folder to `.`. Model, effort, parent, role,
  kind and account start unset. Tags, environment, denied tools and flags
  after -- start empty. Full Permissions, Auto Approve, Keep It Going and
  account connectors start off. The Token Pool starts on except for
  Antigravity. If the Token Pool is off for an existing agent, only a
  person can turn it back on. Keep the existing agent's CLI. Changing
  harnesses needs a conversation handover. Kind defaults and the caller's
  limits still apply. Keep --parent for a child. Use oa agent set or
  oa assist for smaller edits.

  oa tree list                                   List projects as trees (id, name, counts, folder)
  oa tree create FILE.toml|json                  Create/update a project from a manifest file
  oa tree get TREE                               Show a project's manifest
  oa tree export TREE [--toml|--json]            Export tree manifest
  oa tree up TREE [--tag TAG] [--stagger-ms N]   Start stopped agents with staggering
  oa tree adopt TREE HANDLE [--from-fork]        Make HANDLE the project's lead
  oa tree pause TREE [--handle H]… [--handles H,H] [--tag T] [--provider P] [--account A] [--timeout N] [--message TEXT]
     Pause agents at a safe point. Providers are anthropic, openai, google, pi and local.
  oa tree drain TREE [--handle H]… [--handles H,H] [--tag T] [--provider P] [--account A] [--timeout N] [--message TEXT]
     Drain agents to a safe point. Providers are anthropic, openai, google, pi and local.
  oa tree restore TREE [--handle H]… [--handles H,H] [--tag T] [--provider P] [--account A] [--swap OLD=NEW] [--stagger-ms N] [--message TEXT]
     Resume only paused or draining agents. A change of account restarts the matching held runs.
     Providers are anthropic, openai, google, pi and local.

AGENTS:
  oa list [--tree TREE] [--tag TAG] [--json]      List agents with state, CPU/RAM, context% & notes
                                                 JSON includes each agent and terminal's screens
  oa agent show TREE HANDLE | TREE/HANDLE | ID   One agent whole: what auto mode refused it this turn too
  oa agent add TREE HANDLE --cli CLI --cwd DIR [--model M] [--effort E] [--parent P] [--role R]
               [--kind K] [--account A] [--tag T]… [--env KEY=VALUE]… [--deny-tool NAME]…
               [--token-pool on|off] [--full-permissions] [--auto-approve] [--keep-going] [--start]
               [-- FLAG…]
                                                 Add --start to start the agent. Each --tag,
                                                 --env and --deny-tool given is kept. An env value is never
                                                 shown again: oa agent show names the variable. What follows
                                                 -- is given to its harness as written, after the daemon's
                                                 own flags. A variable that is the daemon's to give each
                                                 run (OLO_ARMADA_*, TMPDIR, HOME, SSH_AUTH_SOCK, CONTAINER_HOST,
                                                 the Token Pool's) is refused by name; so is an option it
                                                 doesn't take. An agent's entry for another holds no more
                                                 than its own: no Token Pool, Full Permissions or permission
                                                 flag it lacks, and each tool it is denied is denied there
  oa agent set TREE HANDLE [--env KEY=VALUE]… [--unset-env KEY]… [--deny-tool NAME]…
               [--allow-tool NAME]… [--tag T]… [--untag T]… [-- FLAG…]
                                                 Change an entry's env, denied tools, tags and flags for its
                                                 next start (-- replaces its flags; -- alone takes them
                                                 away). Never restarts it: oa agent show says while it runs
                                                 with what it started with
  oa agent harness TREE HANDLE --cli CLI [--model M] [--effort E] [--restart-now] [--yes]
                                                 A person or the project's named lead can change any
                                                 agent in that project, including the lead. Forks cannot.
                                                 The same harness takes the settings at its next start,
                                                 or Codex resumes now with an explicit model.
                                                 Another harness takes over the same agent with a handover.
  oa lead launch TREE --cli CLI --cwd DIR [--handle lead] [--model M] [--effort E]
               [--full-permissions] [--auto-approve] [--keep-going]
  oa assist TREE HANDLE [--auto-approve on|off] [--keep-going on|off] [--full-permissions on|off]
                                                 Without Full Permissions an agent starts in its harness's
                                                 auto mode. What Claude Code's or Codex's flags is refused,
                                                 and the agent asks in words. Claude Code goes on only at a
                                                 person's own words typed in its terminal: no message does,
                                                 a person's oa send nor a lead's. The lead does it itself,
                                                 or asks a person to type it. (Codex: a person's message
                                                 lets it go on; a lead's is unseen.)
                                                 What Antigravity's flags waits as an approval (oa approve).
                                                 Pi has none.
  oa assist TREE HANDLE [--account-mcp on|off]   The account's MCP connectors (Slack, Calendar, its servers), from
                                                 its next start: off by default; on is a person's alone
  oa assist TREE HANDLE [--message TEXT] [--model ID|default] [--effort LEVEL|default] [--token-pool on|off]
             [--keep-going-after MINUTES] [--keep-going-row N]
             [--auto-approve-after SECONDS] [--kept-prompt no|yes|leave]
                                                 Keep It Going's words (empty: the default) and, at its next
                                                 start, its model, effort and Token Pool. Leaves it running
                                                 (the Token Pool turned on by a person alone)
  oa start TREE HANDLE                           Start or verified-resume an agent
  oa stop TREE HANDLE [--tree]                   Stop agent (never auto-prunes)
  oa prune TREE HANDLE [--yes]                   Remove a stopped agent and all the host keeps of it, for good:
                                                 what goes said first, then asked at a terminal; with --json
                                                 nothing is asked: only --yes prunes
  oa fork TREE HANDLE [--as NEW_HANDLE]          Fork into a new read-only pane
  oa read TREE HANDLE [--lines N] [--raw]        Read screen/last message (redacted by default)
  oa ack-drain TREE HANDLE                       Acknowledge safe point during drain/pause
  oa wait-state TREE HANDLE STATE                working | waiting-for-lead | waiting-for-checks | waiting-for-lane:H
  oa status-note TREE HANDLE [TEXT]              Set/clear live sidebar status note
  oa session import TREE HANDLE --cli CLI --from-home DIR --id CONV_ID --cwd DIR [--target-cwd DIR]
                                                 Bring a conversation in (a person's; the agent stopped; a file there is never replaced)
  oa session use TREE HANDLE ID|--fresh          The conversation its next start resumes, or none (a person's; the agent stopped)
  oa session list TREE HANDLE                    Its conversations: the one it resumes, those it left, those begun from them

WAITING FOR AGENTS (a lead's loop: oa tell → oa wait → read → answer → oa wait):
  oa wait TREE [HANDLE...] [--for turn,asking,exit|any] [--timeout S] [--peek]
                                                 Held by the daemon till one of them has news, then
                                                 each one's: a turn's end with its last words whole,
                                                 a box (tool, input, choices) or a call auto mode
                                                 refused, its end. No HANDLE: the agents below you.
                                                 Each given you once (what came while nobody waited
                                                 comes at once); --peek looks, taking nothing.
                                                 --timeout: 600 s unless said, a day at most. Exits 0
                                                 with news, 124 with none in its time, 1 on an error.
                                                 Keep --timeout under your harness's own limit for a
                                                 command, or run it in the background
  oa last TREE HANDLE                            Its latest turn's last words whole, and its state now

INBOX, MESSAGING & APPROVALS:
  Every TEXT below may be given as --file PATH instead, or --file - for what is on stdin:
  long words, or words that begin with “--”.
  oa watch TREE [--since SEQ] [--role ROLE] [--ack SEQ] [--auto-ack] [--timeout S] [--full]
         [--handle H]... [--kind K]...           Durable event inbox (standing boxes FIRST + explicit ack cursor).
                                                 --handle: only those agents'; --kind: only those kinds
                                                 (agent_idle, agent_done, approval_needed, question_needed,
                                                 auto_mode_refused, agent_exited, state_changed, peer_message,
                                                 message_given, …: the skill lists them all); --full: turns'
                                                 last words whole
  oa send TREE [--tag TAG | HANDLE...] TEXT|--file PATH [--pin]
                                                 Send to one or tagged group with per-agent receipts
                                                 (--pin: kept as a reminder too). A person's one line
                                                 starting with “/” is given as the harness's own command
  oa send TREE HANDLE [TEXT] --attach PATH…      A person's message with files: each put in the agent's
                                                 own folder first, then named to it (no words: by their
                                                 names). An agent sends files with `oa file send`
  oa tell TREE/HANDLE TEXT|--file PATH [--reply-to SID] [--relayed-from PERSON]
                                                 The daemon names the sender. People can write to any
                                                 agent. Only agents can use --relayed-from to pass on
                                                 a person's words within their own project.
                                                 To write outside its project, an agent must be the
                                                 lead and write as itself to the other project's lead.
  oa inbox TREE HANDLE [--pinned]                List agent durable inbox (--pinned: its reminders)
  oa inbox unpin TREE HANDLE ITEM_ID             Remove a reminder (as oa reminder rm)
  oa reminder list TREE HANDLE                   An agent's reminders: given to it again, under the
                                                 line of who set each, each time it compacts
  oa reminder add TREE HANDLE TEXT|--file PATH [--now]
                                                 Set one (--now: given at once too, as a message)
  oa reminder edit TREE HANDLE ID TEXT|--file PATH
                                                 Change its words (yours from then on)
  oa reminder rm TREE HANDLE ID                  Remove one (a person's, by a person alone)
  oa reminder give TREE HANDLE ID                Give it again now (once a box it waits on is answered)
  oa approve TREE HANDLE APPROVAL_ID CHOICE [--allow-mode-change] [--reason TEXT]
                                                 For Antigravity and Codex, omit --reason.
                                                 To explain a rejection, use oa tell.
  oa answer TREE HANDLE QUESTION_ID TEXT|--file PATH
                                                 Answer a standing or queued question. For a Codex list
                                                 give the printed number or one exact label. A person
                                                 answers the shared daemon menu in the terminal.
  oa slow-menu TREE HANDLE --keep-waiting|--switch-faster
  oa key TREE HANDLE KEY                         Send a named key (enter, esc, shift-left, f2, ctrl-f12...)
  oa hook claude                                 Run by Claude Code's hooks the daemon gives it (not by hand):
                                                 the report on stdin, to the daemon, 1.5 s at most; always exits 0
  oa hook claude-wait                            Claude Code's waiting hook (not by hand): held by the daemon while
                                                 its agent is at rest; exits 2 with messages for it, else 0

UNIFIED VERBS:
  oa goal set TREE HANDLE TEXT|--file PATH      Ask the running agent to pursue a goal
  oa goal update TREE HANDLE TEXT|--file PATH   Allow replacing an existing goal
  oa goal clear TREE HANDLE                     Clear a Codex or Claude Code goal
  oa goal show TREE HANDLE                      Read the last request and visible status without typing
                                                 Only people and the project lead can use goal commands.
                                                 Claude Code and Antigravity replace an existing goal on set.
  oa verb TREE HANDLE compact                    Compact conversation (refuses mid-turn/on-box)
  oa verb TREE HANDLE set-effort LEVEL           Save effort and apply it live where supported
                                                 GPT 6.3 Astra takes low, medium, high, xhigh, persistent, max or ultra
  oa verb TREE HANDLE context                    Read structured token/context/cache usage

SLOTS, LOCKS AND JOBS (the skill says when to use which, with a worked line for each):
  oa slot exec NAME [--places N] [--timeout S] -- CMD...
                                                 Run CMD here once N places of slot NAME are had (in
                                                 turn), holding them till it ends: heavy commands
                                                 (builds, tests) where several agents share a machine.
                                                 Exits with CMD's code; 124 if not had in time
  oa lock exec NAME [--timeout S] -- CMD...      The same, one at a time (a landing, a live test run).
                                                 A lock's name is the host's, as a slot's is: name it
                                                 for what it guards (`olo-main-landing`, `port-8443`)
  oa slot list | oa lock list                    Who holds each, who waits
  oa slot set NAME PLACES                        A slot's size: how many may hold it at once, a place
                                                 being one heavy thing (one build, one test run, one
                                                 machine). Any agent may change it, and every tree is
                                                 told. Choose PLACES by the host's processors and memory
                                                 over what one holder uses (1 to 1000). `build` starts
                                                 at one place for two processors, and no more than one
                                                 for 4 GiB of memory. NAME: 1 to 64 letters, digits,
                                                 `-`, `_` and `.`
  oa slot set NAME PLACES --tree TREE            Project TREE's own, any of its agents', told there
                                                 alone: at most PLACES of its agents at once, within
                                                 the host's of that name; 0 takes it away
  oa port forward TREE PORT --to PERSON         The lead forwards a host port to that person's connected apps.
  oa port list TREE                             Show the project's forwards and their local ports.
  oa port edit TREE ID --port N                 Change the host port.
  oa port remove TREE ID                        Close the forward on every connected app.

  oa job run TREE NAME [--slot S] [--lock L] [--cwd DIR] [--out NAME] [--quiet] [--retry-if-provider-busy] -- CMD...
                                                 A command the daemon runs for you in project TREE,
                                                 outliving your turn; its end is told to you
                                                 (--quiet: not). --out NAME: its log's file name (an
                                                 agent's: in its own folder).
                                                 --retry-if-provider-busy: run again, up to 3 times,
                                                 where it failed and its log's last 4 KB say a model
                                                 provider had no room (503, overloaded)
  oa job wait JOB_ID... [--timeout S]            Exits with the job's code: 124 still running when the
                                                 time is up, 125 cancelled, 1 couldn't start
  oa job show JOB_ID | oa job cancel JOB_ID
  oa job rerun JOB_ID                            A person's: the job run again as it was asked (an
                                                 agent's in its sandbox, still its), once it has
                                                 ended; an agent asks for it again with oa job run
  oa job log JOB_ID [--tail N] [--follow] [--raw]
                                                 Its output (escapes taken out unless --raw); --follow
                                                 until it ends, exiting with its code
  oa job list TREE [--running] [--last N] [--archived | --all]
                                                 Every job still running, and the newest 200
                                                 not archived (--archived: the archived alone,
                                                 --all: both)
  oa job archive JOB_ID... | oa job archive --ended TREE | oa job unarchive JOB_ID...
                                                 An ended job out of the list, kept as it was;
                                                 who may is who may cancel it

STATUS BOARD:
  oa board get TREE | oa board add TREE SECTION TEXT [--owner H]
  oa board rm TREE ENTRY_ID                      Its owner (--owner), where that is an agent's
                                                 harness and not you, is told, in the daemon's
                                                 words: what, from where and by whom. A person
                                                 dismisses items in the app, told the same way
  oa board move TREE ENTRY_ID SECTION [--owner H]

AGENT PINS (small windows of an agent's own making, pinned in the app; the skill has the blocks):
  oa pin set TREE NAME [--title T] [--view JSON|FILE|-] [--data JSON|FILE|-] [--owner H]
                                                 Make a pin or set it again (what isn't given stays)
       [--wide on|off]                           Across the whole tab, above the columns (a
                                                 person's choice in the app wins)
       [--picture KEY=PATH]…                     Its pictures (PNG or JPEG), named KEY in its view:
                                                 those given become all it has
       [--no-look]                               Answer the pins, not the picture (below)
       --kind KIND --data JSON|FILE|-            A pin of a kind, ready-made: its data alone, its
                                                 view made of it (refused whole, naming the key,
                                                 where the data hasn't the kind's shape); a --view
                                                 set later makes it a pin of no kind
  oa pin kinds                                   The kinds of pin this host makes, a line each
  oa pin kind KIND                               A kind's shape, and an example that sets as it stands
  oa pin data TREE NAME JSON|FILE|- [--merge]    Set what a pin shows (--merge: only the keys given;
                                                 a kind's pin, its view made again of it)
       [--no-look]
       [--attention WHY|off]                     (set and data) Ask the person to look now, in a
                                                 line; off: take it back (as oa pin attention)
                                                 Each, an agent's, answers what the pin looks like,
                                                 as the person's app draws it: a picture (a PNG in
                                                 your folder of pins' pictures: read it) and in
                                                 words what was cut, waited for 2 s at most; no app
                                                 connected, the words alone. Drawn 6 times a minute
                                                 a pin at most: on a timer, pass --no-look. (A
                                                 person's own answers the pins: oa pin look draws)
  oa pin look TREE NAME [--out FILE]             Look again (5 s at most); --out: the PNG written there
  oa pin collapse TREE NAME…|--all               Fold pins to their titles (yours; the lead's: any)
  oa pin expand TREE NAME…|--all                 Open them again (the last to choose wins: the person
                                                 does it with the latch on a pin's title)
  oa pin unfold TREE NAME…|--all                 As each view suggests (“collapsed”: true at its top)
  oa pin collapse|expand|unfold TREE NAME --section ID…
                                                 The same of a pin's section blocks, by their ids
                                                 (a host older refuses, rather than fold the pin)
  oa pin attention TREE NAME WHY|off             Your pin asks for the person: its box marked with
                                                 WHY, the tab's badge, a notification; a pin asks
                                                 once in 10 min, you 3 times in any 10 min, with 3
                                                 asking pins at most; it ends when they press it or
                                                 say Got It, or you say off
  oa pin updating TREE NAME [--percent 0..100] [--note TEXT] | --clear
                                               Pause answers while you prepare a pin update
  oa pin answer TREE NAME TEXT [--press ID]      Answer a press on your pin, shown at the button pressed
                                                 (the latest press, or ID's: oa pin list says them); it ends the press
  oa pin answer TREE NAME --working TEXT [--progress N/M] [--press ID]
                                                 Say what you are doing for a press, and how far, till your answer
  oa pin press TREE NAME ACTION [--fields JSON] [--attach [BLOCK=]PATH]…
                                                 Press a pin's button, as the person does in the app:
                                                 a person's alone (an agent is refused). --attach:
                                                 a file for its attach block BLOCK (left out where it
                                                 has one; a path with an = in it: ./NAME), put in the
                                                 owner's own folder and named to it with the press
  oa pin list TREE | oa pin rm TREE NAME
  oa pin source TREE NAME --every SECONDS [--cwd DIR] [--merge] [--always] -- COMMAND…
                                                 Your pin updates itself: COMMAND, run as you every
                                                 SECONDS while someone has the project's pins in
                                                 front of them (--always: whoever looks), prints its
                                                 data as JSON (--merge: only the keys it prints)
  oa pin source TREE NAME [--pause|--resume|--run|--off]
                                                 Its source, said; paused, resumed, run now or taken
                                                 off (its owner, the project's lead or a person)
  oa pin file TREE NAME PATH… [--note TEXT]      Put files on your pin for the person to save (they
                                                 see each with Save; kept as long as the pin has
                                                 it): a file put again by its name replaces it
  oa pin file TREE NAME                          Its files, each by its KEY (its name made a key)
  oa pin file TREE NAME --rm KEY…                Take them off (its owner, the project's lead or a
                                                 person): gone from the host
  oa pin file TREE NAME --get KEY… [--out DIR]   Fetch them back here (its owner, the project's lead):
                                                 made new beside any of that name, checked

ACTIVITY (what concerns the people of a tree: files sent, pins, what an agent asks of them,
an agent stopped or out of quota, a failed job, and what each person did; the app's Activity tab):
  oa activity TREE [--kind file|pin|wants|agent|job|people]… [--archived] [--before SEQ] [--limit N]
                                                 Newest first (the lead: the tree's; an agent: its own
        and its agents'); each item's SEQ, when, what, and answered (by whom) or removed where it
        is now. What people did is listed, never counted as new; --json says how the host knew each
  oa activity TREE --sort when|who|what [--down] [--skip N] [--kind K]… [--archived] [--limit N]
                                                 In the order of a column of the app's: oldest first,
        by name, or by kind (files, pins, wants, agents, jobs, people) then words; --down the
        other way; alike, newest first. Pages past the first N with --skip
  oa activity TREE mark SEQ… --seen|--unseen|--archive|--unarchive
                                                 A person's own marks (an agent has none)

FILES BOTH WAYS (send a file to the person; a file the person pasted):
  oa file send PATH… [--note TEXT]               Send files to the people of your tree: kept on the
        host for them, shown in Olo Agent Armada, till removed (1 GB a file, 4 GB a tree); each
        says its item's id
  oa file list TREE | oa file rm TREE ITEM…      What was sent (the lead: all; an agent: its own)
        A file the person pasted or dropped into your terminal is in your own folder, read-only,
        its path typed at your prompt (…/agents/ID/files/NAME): read it there, copy it to change it;
        it goes once older than the tree's retention_days, so copy what you need longer than that
  oa file pasted TREE HANDLE [--rm NAME… | --all]
                                                 A person's: what was pasted into an agent (name,
        size, when), and removing it (the folder holds 4 GB)

REMOTE TOKEN POOL & AGENT SCREENS:
  oa pool status                                 Show accounts, quota and usage (people only)
  oa pool enable ID | oa pool disable ID | oa pool rm ID
  oa screen list [--tree TREE] | oa screen start NAME [--width W] [--height H] [--assign HANDLE] [-- CMD...]
        a real Olo screen on this host (Agent Screens, set up from the app); started by an
        agent it is that agent's. Drive it with olo-screen (look, tree, click, type, run: olo-screen --help).
        The list shows screens you may act on. A person can limit it to one project with --tree.
{SCREEN_STOP}
  oa screen assign NAME [HANDLE]
  oa screen vault NAME
  oa screen fill NAME ITEM_ID [FIELD] --window ID FIND
  oa screen paste-secret TREE HANDLE NAME op://... --window ID FIND
        FIND is --name TEXT, --role ROLE, both flags, or --match ROLE:TEXT.
        The field must have the keyboard. Refusals exit 3 and report confirmed characters.
        With --json, reason is a fixed code and confirmed is the character count.
        If the daemon's reply is lost, confirmed is null.
        A dialog drawn inside the same window can take focus after the field check.

A PROJECT'S VAULT (AGENTS CAN USE SHARED ITEMS):
  oa vault list TREE                             What is in the project's Vault, and who added it
  oa vault add TREE TITLE [--username U] [--password-stdin] [--url URL] [--notes TEXT] [--category C]
                                                 Add an item (any agent of the project, or a person)
  oa vault import TREE op://VAULT/ITEM [--private]
                                                 Import from Passwords or 1Password
  oa vault reserve TREE ITEM ROLE                Reserve an unshared release key (crx, ed25519 or ml-dsa-87)
  oa vault public TREE ITEM                      Show the role, SHA-256 fingerprint and public key in base64
  oa vault grant-signing TREE AGENT REPO TAG [--item ITEM]
                                                 Let this run sign with the shared release keys
  oa vault revoke-signing TREE [--item ITEM]     End signing permission for the project or one key
  oa vault check-signing TREE ITEM ROLE REPO TAG FINGERPRINT
                                                 Check the grant, sharing and public key
  oa vault sign TREE ITEM ROLE REPO TAG FINGERPRINT
                                                 Read the CRX digest (32 bytes) or manifest (up to 1 MiB)
                                                 from stdin and print the signature in base64
  oa vault allow-ssh SHA256:…                    Clear an SSH fingerprint after removing all reservations
  oa vault share TREE ITEM… [--for 1h | --off]   Change sharing for project agents
  oa vault get TREE ITEM_ID [--field KEY]        Read a field, or the item (an SSH key isn't read: ssh and
                                                 git sign with it through the agent's SSH agent)
  oa vault rm TREE ITEM_ID                       Remove an item: a person, or the agent that added it

PROVIDERS, SKILLS, TOKEN POOL & DIRECT ACCOUNT SIGN-IN:
{PROVIDERS}
  oa provider pool <claude|codex|pi> on|off      Toggle Token Pool for a harness (auto-restarts & resumes live agents)
  oa provider login <claude|codex|agy>           Interactive direct sign-in / switch account (auto-restarts & resumes)
  oa provider skills <claude|codex|agy|pi>       Install Olo's skills where it reads them, as the Providers tab does
                                                 (a person's; the account's own daemon puts them at each agent's start)
  oa mcp list TREE [--host]                      List managed servers. Only people manage shared entries or sign in.
                                                 For mcp and skill use --global (also --host) or repeat --project TREE.
                                                 On edit or assign, TREE selects the current entry.
                                                 For shared fields use PROJECT=ITEM_ID:FIELD,PROJECT=ITEM_ID:FIELD.
  oa mcp show|remove|test TREE NAME [--host]     Test reads the tool list without calling a tool.
  oa mcp add|edit TREE NAME --harnesses claude,codex [--host]
                                                 Give --url URL [--auth none|oauth | --header NAME=ITEM_ID:FIELD]
                                                 or --command PROGRAM [--env KEY=ITEM_ID:FIELD]... [-- ARGS...].
                                                 Edit replaces the settings. Never put secrets in arguments or URLs.
  oa mcp enable|disable TREE NAME --harnesses LIST [--host]
  oa mcp sign-in TREE NAME --harness codex [--host]
  oa mcp finish|cancel TREE NAME [--host]        Finish reads the callback URL from standard input.
  oa skill list TREE [--host]                    List imported skills for the project or globally.
  oa skill show|remove|reload TREE NAME [--host] Reload reports when agents can use the installed files.
  oa skill import TREE NAME --from FOLDER --harnesses LIST [--preview] [--host]
  oa skill update TREE NAME [--preview] [--host] Read the original folder again.
  oa skill assign TREE NAME --harnesses LIST     Change programs and scope with --global or repeated --project TREE.
  oa skill list [--json]                         Olo's skills for each harness here: where it reads them, how they stand
  oa skill install [CLI...]                      Put them there now, as whoever runs this, no daemon (none named: each
                                                 harness on the host); an agent's own CLAUDE_CONFIG_DIR/CODEX_HOME too
  oa skill show [NAME]                           Print one (olo-agent-armada, the default; olo-screens)
  oa agy status | oa agy login                   Shortcuts for Antigravity direct sign-in
";

/// Check the whole stop list before sending the first request. For TREE-first
/// commands a flag after TREE or `--` can belong to the input.
fn verb_help(args: &[String]) -> Option<String> {
    let mut args = args.iter().map(String::as_str).filter(|arg| *arg != "--json");
    let mut stop = args.clone();
    if stop.next() == Some("screen") && stop.next() == Some("stop") && stop.any(|arg| matches!(arg, "-h" | "--help")) {
        return Some(format!("Usage\n{SCREEN_STOP_HELP}\n"));
    }
    if !matches!(args.next_back(), Some("-h" | "--help")) {
        return None;
    }
    let words: Vec<_> = args.collect();
    let verb = match words.as_slice() {
        [] => return None,
        ["provider", ..] => {
            let usage = help();
            let lines: Vec<_> = usage.lines().skip_while(|line| !line.starts_with("  oa provider ")).take_while(|line| line.starts_with("  ")).collect();
            return Some(format!("Usage\n{}\n", lines.join("\n")));
        }
        ["agent", "upsert"] => &["agent", "add"][..],
        words if words.contains(&"--") => return None,
        words => words,
    };
    let full = help();
    let lines: Vec<_> = full.lines().collect();
    let mut usage = String::new();
    for (at, &line) in lines.iter().enumerate() {
        let Some(forms) = line.strip_prefix("  oa ") else { continue };
        let matches_verb = forms.split(" | oa ").any(|form| {
            let mut words = form.split_whitespace();
            verb.iter().all(|arg| words.next().is_some_and(|syntax| syntax.split('|').any(|name| name == *arg))) && matches!(words.next(), Some("TREE" | "TREE/HANDLE"))
        });
        if matches_verb {
            for &line in std::iter::once(&line).chain(lines[at + 1..].iter().take_while(|line| line.starts_with("   "))) {
                usage.push_str(line);
                usage.push('\n');
            }
        }
    }
    (!usage.is_empty()).then(|| format!("Usage\n{usage}"))
}

pub fn run_from_args(args: Vec<String>) -> i32 {
    if let [verb, socket, revision] = args.as_slice() && verb == "mcp-pipe" {
        return i32::from(integrations::pipe(socket, revision).is_err());
    }
    if let [hook, status, program] = args.as_slice() && hook == "hook" && status == "quota-v1" {
        return crate::status::run(program);
    }
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        print!("{}", help());
        return 0;
    }
    if matches!(args[0].as_str(), "-V" | "--version") {
        println!("oa / olo-armadad {}", env!("CARGO_PKG_VERSION"));
        return 0;
    }
    if let Some(usage) = verb_help(&args) {
        print!("{usage}");
        return 0;
    }

    // Internal daemon subcommands (`olo-armadad daemon` / `bridge` / `quic-bridge` /
    // `stdio-bridge`).
    if args[0] == "daemon" && args.get(1).is_none_or(|a| a.starts_with('-')) {
        return run_daemon_cmd(&args[1..]);
    }
    if args[0] == "vault-service" {
        return match crate::vault_service::run() {
            Ok(()) => 0,
            Err(why) => {
                eprintln!("Armada Vault: {why}");
                1
            }
        };
    }
    if args[0] == "vault-provision" {
        let [_, daemon_user] = args.as_slice() else {
            eprintln!("Usage: olo-armadad vault-provision DAEMON_USER");
            return 2;
        };
        return match crate::vault_service::provision(daemon_user) {
            Ok(()) => 0,
            Err(why) => {
                eprintln!("Armada Vault: {why}");
                1
            }
        };
    }
    if args[0] == "bridge" {
        return run_bridge_cmd(&args[1..]);
    }
    if args[0] == "quic-bridge" {
        return run_quic_bridge_cmd(&args[1..]);
    }
    if args[0] == "stdio-bridge" {
        return run_stdio_bridge_cmd(&args[1..]);
    }
    // (`screen-relay [--once] RUN HELPER-ID ARGS...`: the app watching an agent's screen;
    // `--once`, a command of the helper's whose end it waits for.)
    if args[0] == "screen-relay" {
        let once = args.get(1).is_some_and(|a| a == "--once");
        let at = if once { 2 } else { 1 };
        let (Some(run), Some(helper)) = (args.get(at), args.get(at + 1)) else {
            eprintln!("olo-armadad screen-relay: say [--once] RUN HELPER-ID ARGS...");
            return 2;
        };
        return match crate::stdio_bridge::screen_relay(&default_socket_path(), run, helper, &args[at + 2..], once) {
            Ok(code) => code,
            Err(why) => {
                eprintln!("olo-armadad screen-relay: {why}");
                1
            }
        };
    }
    if args[0] == "setup-host" {
        return run_setup_host_cmd(&args[1..]);
    }
    // (Olo's skills where this account's harnesses read them, as whoever runs it, with no
    // daemon: `run_skill`.)
    if args[0] == "skill" && match args.get(1).map(String::as_str) {
        Some("list") => args[2..].iter().all(|a| a == "--json"),
        Some("show") => args.len() <= 3,
        None | Some("install" | "--json") => true,
        _ => false,
    } {
        return run_skill(&args[1..]);
    }
    // (A harness's hook, given by the daemon as it started the agent: see `run_hook`.)
    if args[0] == "hook" {
        if args.get(1).map(String::as_str) == Some("claude-wait") {
            return run_hook_wait(&crate::server::default_socket_path());
        }
        return run_hook(args.get(1).map(String::as_str).unwrap_or_default(), &crate::server::default_socket_path());
    }

    // (A pin's source: the words after its `--` are its command's own, a `--json` among them.)
    if args[0] == "pin" && args.get(1).map(String::as_str) == Some("source") {
        return crate::pin_cmd::source(&args[2..]);
    }
    // (Files on a pin: read and sent, and fetched, by this `oa`, as whoever runs it.)
    if args[0] == "pin" && args.get(1).map(String::as_str) == Some("file") {
        let json = args.iter().any(|a| a == "--json");
        let rest: Vec<String> = args[2..].iter().filter(|a| *a != "--json").cloned().collect();
        return crate::pin_file_cmd::run(&rest, json);
    }
    // An MCP server can take its own --json after the separator.
    let options = if args[0] == "mcp" { before_flags(&args).0.len() } else { args.len() };
    let json_out = args[..options].iter().any(|a| a == "--json");
    let clean: Vec<String> = args.into_iter().enumerate().filter_map(|(i, a)| (i >= options || a != "--json").then_some(a)).collect();
    if clean.is_empty() {
        print!("{}", help());
        return 0;
    }

    // Subcommands that run directly without an existing daemon.
    if clean[0] == "daemon" {
        match clean.get(1).map(String::as_str) {
            Some("start") => return run_daemon_cmd(&clean[2..]),
            Some("setup-host") => return run_setup_host_cmd(&clean[2..]),
            _ => {}
        }
    }

    if clean[0] == "agy" && clean.get(1).map(String::as_str) == Some("login") && clean.len() == 2 && !json_out {
        return run_interactive_provider_login(CliKind::Antigravity);
    }
    if clean[0] == "provider" && clean.get(1).is_some_and(|v| matches!(v.as_str(), "list" | "account" | "confirm" | "mode" | "inspect-programs" | "setup-program")) {
        return provider_cmd::run(&clean[1..], json_out);
    }
    if clean[0] == "provider" && clean.get(1).map(String::as_str) == Some("login") && clean.len() == 3 && !json_out {
        let Some(cli) = CliKind::parse(&clean[2]) else {
            eprintln!("error: unknown provider `{}` (expected claude|codex|agy)", clean[2]);
            return 2;
        };
        return run_interactive_provider_login(cli);
    }
    if clean[0] == "file" && clean.get(1).map(String::as_str) == Some("send") {
        return crate::file_cmd::send(&clean[2..], json_out);
    }
    if crate::pin_cmd::asks_more(&clean) {
        return crate::pin_cmd::set(&clean, json_out);
    }
    if clean[0] == "prune" {
        return crate::prune_cmd::run(&clean[1..], json_out);
    }
    if clean[0] == "agent" && clean.get(1).is_some_and(|a| a == "harness") {
        return crate::harness_cmd::run(&clean[2..], json_out);
    }
    if matches!(clean[0].as_str(), "job" | "slot" | "lock") {
        return crate::job_cmd::run(&clean, json_out);
    }
    // (Several screens stopped, and one project's listed.)
    if clean[0] == "screen" && ((clean.get(1).map(String::as_str) == Some("stop") && clean.len() > 3) || (clean.get(1).map(String::as_str) == Some("list") && clean.iter().any(|a| a == "--tree"))) {
        return screen_cmd(&clean, json_out);
    }

    // (`--allow-sudo` of `oa agent add`, `lead launch` and `assist`, before ARMADA-HOST-15
    // (2026-12-08): taken, and said to do nothing.)
    if clean[0] != "daemon" && clean.iter().any(|w| w == "--allow-sudo") {
        eprintln!("note: --allow-sudo does nothing now: an agent may use sudo as the host account may");
    }
    let guarded_fill = clean[0] == "screen" && matches!(clean.get(1).map(String::as_str), Some("fill" | "paste-secret"));
    let (mut req, show) = match if clean[0] == "agent" && clean.get(1).is_some_and(|part| part == "show") {
        ShowTarget::parse(&clean[2..]).map(|target| (target.request(), Some(target)))
    } else {
        parse_request(&clean).map(|req| (req, None))
    } {
        Ok(parsed) => parsed,
        Err(e) if guarded_fill && e == FillRefusal::FindRequired.words() => return print_screen_fill(&FillReport::refused(FillRefusal::FindRequired), json_out),
        Err(e) => {
            eprintln!("error: {e}");
            return 2;
        }
    };
    if json_out
        && clean[0] == "list"
        && let Request::AgentList { include_screens, .. } = &mut req
    {
        *include_screens = true;
    }

    let sock = match crate::server::client_socket_path() {
        Ok(sock) => sock,
        Err(why) => {
            eprintln!("error: {why}");
            return 2;
        }
    };
    let caller = CallerContext { include_token_pool: matches!(req, Request::DaemonStatus), ..local_caller() };

    // (Held by the daemon, as long as it says, and asked again across its update.)
    if let Request::Wait { .. } = req {
        return crate::cli_wait::run(&sock, caller, req, json_out);
    }
    // (A person's message's files, put in the agent's own folder first, as the app puts
    // them: the message names them as the host answered. An agent's are named as given,
    // and the daemon refuses them in its words. A press's files, the same, put for the
    // pin's owner by the block each is for: `pin_cmd::put_for_press`.)
    let (req, put) = match req {
        Request::Send { selector, text, envelope, pin, place, about, files } if !files.is_empty() => {
            let as_agent = std::env::var(ENV_AGENT).is_ok_and(|a| !a.is_empty());
            let handle = selector.handles.first().cloned().unwrap_or_default();
            let names = if as_agent {
                files.iter().map(|p| Path::new(p).file_name().map_or_else(|| p.clone(), |n| n.to_string_lossy().into_owned())).collect()
            } else {
                match crate::file_cmd::put_for_message(&sock, caller.user.as_ref(), &selector.tree_id, &handle, &files) {
                    Ok(names) => names,
                    Err(e) => {
                        eprintln!("error: {e}");
                        return 1;
                    }
                }
            };
            let put = if as_agent { Vec::new() } else { names.clone() };
            ((Request::Send { selector, text, envelope, pin, place, about, files: names }), put)
        }
        Request::PinAction { tree_id, name, action, values, attached: Some(asked), grid, ticked } => match crate::pin_cmd::put_for_press(&sock, caller.user.as_ref(), &tree_id, &name, asked) {
            Ok(put) => {
                let names = put.files.values().flatten().cloned().collect();
                (Request::PinAction { tree_id, name, action, values, attached: Some(put), grid, ticked }, names)
            }
            Err(e) => {
                eprintln!("error: {e}");
                return 1;
            }
        },
        req => (req, Vec::new()),
    };
    // (Only these agents' events: sorted here too, for a daemon from before `--handle`.)
    let watched: Vec<String> = match &req {
        Request::Watch { handles, .. } => handles.clone(),
        _ => Vec::new(),
    };
    let env = RpcEnvelope { id: 1, caller, request: req };
    let reply = if guarded_fill {
        let wait = env.request.answered_within();
        unix_rpc_tracked(&sock, &env, olo_armada_proto::WIRE_LEVEL, wait)
    } else {
        send_with_files(&sock, &env, put).map_err(RpcFailure::BeforeRequest)
    };
    match reply.map(|mut reply| {
        if let Some(ResponseData::Events { standing_boxes, waiting_for_lead, events, .. }) = reply.data.as_mut().filter(|_| !watched.is_empty()) {
            standing_boxes.retain(|a| watched.contains(&a.handle));
            waiting_for_lead.retain(|a| watched.contains(&a.handle));
            events.retain(|e| e.handle.as_ref().is_some_and(|h| watched.contains(h)));
        }
        reply
    }) {
        Ok(reply) if reply.ok && !json_out && clean.first().map(String::as_str) == Some("project") => {
            show_projects(reply.data);
            0
        }
        Ok(reply) => {
            if reply.ok && let Some(target) = show {
                return show_agent(reply, target, json_out);
            }
            if let Some(ResponseData::ScreenFillReport(report)) = &reply.data {
                return print_screen_fill(report, json_out);
            }
            if guarded_fill && reply.error_code.as_deref() == Some("invalid_json") {
                return print_screen_fill(&FillReport::refused(FillRefusal::Unsupported), json_out);
            }
            if json_out {
                println!("{}", serde_json::to_string_pretty(&reply).unwrap_or_default());
                return if reply.ok { 0 } else { 1 };
            }
            if !reply.ok {
                eprintln!("error ({}): {}", reply.error_code.as_deref().unwrap_or("error"), reply.error.as_deref().unwrap_or("unknown error"));
                return 1;
            }
            if matches!(env.request, Request::AgentAckDrain { .. })
                && let Some(ResponseData::Agent(agent)) = &reply.data
                && !matches!(agent.state, AgentState::Paused { .. } | AgentState::Draining { .. })
            {
                println!("Nothing to acknowledge. No pause or drain is pending for {}. Go on with your work.", agent.handle);
                return 0;
            }
            if let Some(ResponseData::Last(h)) = &reply.data {
                crate::cli_wait::print_happening(&clean[1], h);
            } else if let Some(data) = reply.data {
                // (A sorted Activity's next page is past the items listed: its --skip.)
                let sorted_past = clean.iter().any(|a| a == "--sort").then(|| number::<u32>(&clean, "--skip").ok().flatten().unwrap_or(0));
                print_human(&data, clean.iter().any(|a| a == "--toml"), clean.iter().any(|a| a == "--full"), sorted_past);
                // (What a fork answers to what Claude Code keeps for a person: a fork an
                // agent makes starts with No, a person's keeps its source's. Where the daemon
                // answers a fork in words, its words say it.)
                if clean.first().map(String::as_str) == Some("fork")
                    && let ResponseData::Agent(fork) = &data
                    && fork.cli == CliKind::Claude
                    && let Some(kept) = fork.kept_prompt
                {
                    println!("  {}", kept.fork_said());
                }
                // (By which road it was answered: keys, for now, its box read again first.)
                match clean.first().map(String::as_str) {
                    Some("approve") => println!("  answered by keys typed into its box, its screen read again first"),
                    Some("answer") => println!("  answered by keys typed into its question"),
                    Some("board") if clean.get(1).map(String::as_str) == Some("rm") => {
                        println!("  its owner, where that is an agent's harness and not you, is told it was taken off and by whom (with others taken off at once, in one message)")
                    }
                    _ => {}
                }
            }
            0
        }
        Err(RpcFailure::AfterRequest(_)) if guarded_fill => {
            if json_out {
                println!("{}", serde_json::json!({ "confirmed": null, "reason": FillRefusal::DeliveryUnknown }));
            } else {
                eprintln!("The daemon stopped answering. The number of characters sent is unknown.");
            }
            FILL_REFUSED
        }
        Err(RpcFailure::BeforeRequest(e) | RpcFailure::AfterRequest(e)) => {
            if json_out {
                println!("{}", serde_json::json!({ "ok": false, "error": e }));
            } else {
                eprintln!("error: {e}");
            }
            1
        }
    }
}

fn print_screen_fill(report: &FillReport, json: bool) -> i32 {
    if json {
        println!("{}", serde_json::json!(report));
    } else if let (Some(FillRefusal::NoMatch), Some(name)) = (report.reason, &report.focused_name) {
        eprintln!("No shown editable field matches. The focused field is named “{name}”. Confirmed characters: {}.", report.confirmed);
    } else if let Some(reason) = report.reason {
        eprintln!("{} Confirmed characters: {}.", reason.words(), report.confirmed);
    } else {
        println!("Dispatched {} character(s) to the chosen window.", report.confirmed);
    }
    if report.reason.is_some() { FILL_REFUSED } else { 0 }
}

/// A Codex agent's sandbox, as `oa agent show` says it (codex-no-sandbox): none, and what its
/// reviewer is asked in auto mode (seen on the mock, 0.174: a forced `rm` sent to it, every
/// other command and edit run unasked); or a person's, where `oa` may not reach the daemon.
fn codex_sandbox_said(a: &olo_armada_proto::AgentView) -> String {
    match (&a.sandbox, a.full_permissions, a.auto_mode) {
        (Some(sandbox), _, _) => format!("{sandbox}, a person’s choice: `oa` may not reach the daemon from inside it"),
        (None, true, _) => "none (Full Permissions: Codex asks nothing)".to_owned(),
        (None, false, Some(true)) => "none: its commands and edits run unasked; Codex’s reviewer is asked only about what Codex sends it, such as a forced `rm`".to_owned(),
        (None, false, Some(false)) => "none".to_owned(),
        // (A daemon from before, which says neither: its Codex agents had `--approve-for-me`'s.)
        (None, false, None) => "not told by this host's daemon, which is from before Codex ran with none".to_owned(),
    }
}

/// `oa project …`'s answer: the project made or changed, then every project, a line each
/// (its name, its id, its agents in words, its folder).
fn show_projects(data: Option<ResponseData>) {
    let (made, trees) = match data {
        Some(ResponseData::Project { tree_id, trees }) => (Some(tree_id), trees),
        Some(ResponseData::Trees(trees)) => (None, trees),
        _ => return,
    };
    if let Some(t) = made.as_ref().and_then(|id| trees.iter().find(|t| &t.tree_id == id)) {
        println!("project “{}”: its id, for oa, is {}; its folder {}", t.name, t.tree_id, t.root_cwd);
        return;
    }
    if trees.is_empty() {
        println!("no projects yet: make one with oa project create NAME --folder DIR");
    }
    let name_w = trees.iter().map(|t| t.name.chars().count()).max().unwrap_or(0).max(4);
    let id_w = trees.iter().map(|t| t.tree_id.chars().count()).max().unwrap_or(0).max(2);
    // (Its lead, who a lead of another project writes to: `oa tell TREE/LEAD`.)
    let lead = |t: &olo_armada_proto::TreeSummary| t.lead.as_ref().map_or_else(|| "no lead".to_owned(), |l| format!("lead {l}"));
    let lead_w = trees.iter().map(|t| lead(t).chars().count()).max().unwrap_or(0);
    // (How many of its agents run, and how many need the person: its agents and its pins.)
    let state = |t: &olo_armada_proto::TreeSummary| {
        let running = match (t.live_agents, t.total_agents) {
            (_, 0) => "no agents".to_owned(),
            (0, _) => "none running".to_owned(),
            (live, total) if live == total => format!("{live} running"),
            (live, total) => format!("{live} of {total} running"),
        };
        match t.attention_count + t.pins_wanting {
            0 => running,
            1 => format!("{running}, 1 needs you"),
            n => format!("{running}, {n} need you"),
        }
    };
    let state_w = trees.iter().map(|t| state(t).chars().count()).max().unwrap_or(0);
    for t in &trees {
        let line = format!("{:<name_w$}  {:<id_w$}  {:<state_w$}  {:<lead_w$}  {}", t.name, t.tree_id, state(t), lead(t), t.root_cwd);
        println!("{}", line.trim_end());
    }
}

fn elevation_end(seconds: i64) -> String {
    let end = seconds.saturating_mul(1000);
    format!("{} {}", day_of(end), clock_of(end))
}

/// The agent named by `oa agent show`, selected from the daemon's authorized list.
enum ShowTarget<'a> {
    Handle { tree: &'a str, handle: &'a str },
    Id(&'a str),
}

impl<'a> ShowTarget<'a> {
    fn parse(words: &'a [String]) -> Result<Self, String> {
        const USAGE: &str = "usage: oa agent show TREE HANDLE, TREE/HANDLE or ID";
        match words {
            [reference, ..] if reference.contains(char::is_whitespace)
                || (reference.contains('/') && words.len() > 1) =>
            {
                Err("Give TREE/HANDLE or the ID by itself.".into())
            }
            [reference] => match reference.split_once('/') {
                Some((tree, handle)) if !tree.is_empty() && !handle.is_empty() && !handle.contains('/') => Ok(Self::Handle { tree, handle }),
                None if olo_armada_proto::is_full_id(reference) => Ok(Self::Id(reference)),
                _ => Err(USAGE.into()),
            },
            [tree, handle] => Ok(Self::Handle { tree, handle }),
            _ => Err(USAGE.into()),
        }
    }

    fn request(&self) -> Request {
        // (The daemon scopes the list to the caller's project as it already does for oa list.)
        let tree_id = match self {
            Self::Handle { tree, .. } => Some((*tree).to_owned()),
            Self::Id(_) => None,
        };
        Request::AgentList { tree_id, tag: None, include_screens: false }
    }

    fn matches(&self, agent: &olo_armada_proto::AgentView) -> bool {
        match self {
            Self::Handle { tree, handle } => agent.tree_id == *tree && agent.handle == *handle,
            Self::Id(id) => agent.agent_id.eq_ignore_ascii_case(id),
        }
    }

    fn missing(&self) -> String {
        match self {
            Self::Handle { tree, handle } => format!("no agent `{handle}` in `{tree}`"),
            Self::Id(id) => format!("no agent with ID `{id}`"),
        }
    }
}

/// Show the whole agent, including what auto mode refused this turn.
fn show_agent(reply: RpcReply, target: ShowTarget<'_>, json_out: bool) -> i32 {
    let found = match reply.data {
        Some(ResponseData::Agents(list)) => list.into_iter().find(|a| target.matches(a)).ok_or_else(|| ("not_found", target.missing())),
        _ => Err(("bad_reply", "the daemon didn’t answer with a list of agents".into())),
    };
    if json_out {
        let said = match found {
            Ok(a) => RpcReply { id: reply.id, ok: true, error: None, error_code: None, data: Some(ResponseData::Agent(a)) },
            Err((code, why)) => RpcReply { id: reply.id, ok: false, error: Some(why), error_code: Some(code.into()), data: None },
        };
        println!("{}", serde_json::to_string_pretty(&said).unwrap_or_default());
        return if said.ok { 0 } else { 1 };
    }
    let a = match found {
        Ok(a) => a,
        Err((code, why)) => {
            eprintln!("error ({code}): {why}");
            return 1;
        }
    };
    let (tree, handle) = (&a.tree_id, &a.handle);
    println!("{tree}/{handle}  {}  {}", a.cli.as_str(), a.state.short_label());
    // (Out of quota: whose its menu is, first, where it stands; till when, as its harness
    // says it.)
    if let AgentState::QuotaExhausted { detail, reset_at, .. } = &a.state {
        // (A count of the time left, said when it was drawn, is said as its moment.)
        let at = reset_at.map(|at| format!("{} {} UTC", day_of(at), clock_of(at)));
        let till = a.state.resets_said().map(str::to_owned).or(at).map(|w| format!(" till {w}")).unwrap_or_default();
        let menu = if a.state.limit_menu_stands() { "its menu is yours to answer, in its terminal (an agent may stop it, never answer it): " } else { "" };
        println!("  {menu}out of quota{till}");
        println!("    {}", detail.lines().next().unwrap_or_default());
    }
    if let Some(elevation) = &a.elevation {
        println!("  elevated: sudo without a password until {} UTC", elevation_end(elevation.until_epoch_secs));
    }
    println!("  folder:  {}", a.cwd);
    if a.cli != CliKind::Command {
        let reported = a.lineage.started_with.as_ref().and_then(|start| start.reported_model.as_deref()).filter(|_| a.pid.is_some());
        if let Some((model, effort)) = a.live_codex_footer() {
            println!("  running: {model} {effort}");
        } else if let Some(model) = reported {
            println!("  run model: {model}");
        }
        println!("  entry model: {}{}", a.model.as_deref().unwrap_or("CLI default"), a.effort.map(|e| format!(" ({} effort)", e.as_str())).unwrap_or_default());
    }
    if let Some(p) = &a.parent_handle {
        println!("  lead:    {p}");
    }
    let modes: Vec<&str> = [(a.full_permissions, "Full Permissions"), (a.auto_approve, "Auto Approve"), (a.keep_going, "Keep Going")].into_iter().filter(|(on, _)| *on).map(|(_, n)| n).collect();
    if !modes.is_empty() {
        println!("  with:    {}", modes.join(", "));
    }
    // (What its entry holds for its runs: its variables by name alone, a value never shown.)
    for (label, said) in [("tags:   ", a.tags.join(", ")), ("env:    ", a.env_names.join(", ")), ("denied: ", a.deny_tools.join(", ")), ("flags:  ", a.flags.join(" "))] {
        if !said.is_empty() {
            println!("  {label} {said}");
        }
    }
    if a.restart_pending {
        println!("  running with what it started with: its next start takes its entry as it is now");
    }
    if let Some(why) = &a.kept_off {
        println!("  off:     {why}");
    }
    if a.cli == CliKind::Codex {
        println!("  sandbox: {}", codex_sandbox_said(&a));
        println!("  Faster-model menus dismissed: {}", a.codex_wait_menu_dismissals);
        println!("  Model kept at rate-limit menus: {}", a.codex_rate_limit_keeps);
    }
    // (What its last start found its folder's settings (and Codex's, the account's own)
    // bring that runs as the account, always (ARMADA-HOST-21); Codex's hooks, and whose
    // review decides its commands.)
    if let Some(with) = &a.lineage.started_with {
        if a.cli == CliKind::Codex {
            if with.codex_update_check_disabled {
                println!("  updates: passed -c check_for_update_on_startup=false to skip Codex’s update check");
            }
            if with.codex_hooks {
                println!("  hooks:   Olo Agent Armada’s, the account’s and its folder’s, run unreviewed (Codex’s check of hooks is off for it)");
            } else {
                let why = with.codex_unhooked.map_or("its Codex didn’t take --dangerously-bypass-hook-trust", olo_armada_proto::CodexUnhooked::said);
                println!("  hooks:   none of Olo Agent Armada’s: {why} (its messages typed, its boxes read from its screen)");
            }
            if with.reviewer {
                println!("  review:  Codex’s own review decides its commands; Auto Approve answers only a box Codex itself shows");
            }
        }
        if let Some(brings) = with.brings.as_deref() {
            let mut said = brings.sentences(olo_armada_proto::Whose::Folder);
            said.extend(brings.sentences(olo_armada_proto::Whose::Account));
            if said.is_empty() {
                println!("  its start: its folder’s settings bring nothing that runs as the account");
            }
            for (n, sentence) in said.iter().enumerate() {
                println!("{}{sentence}", if n == 0 { "  its start: " } else { "             " });
            }
        }
    }
    if let Some(note) = a.status_note.as_deref().filter(|n| !n.is_empty()) {
        println!("  note:    {note}");
    }
    if let Some(r) = &a.refused {
        println!("  {}", r.line());
        let kept = r.calls.len();
        if (r.count as usize) > kept {
            println!("    (the latest {kept} of {}:)", r.count);
        }
        for c in &r.calls {
            let at = ago(c.at_ms);
            let why = if c.reason.is_empty() { String::new() } else { format!("  {}", c.reason) };
            // (A call of several lines under its first, each where the first began.)
            let mut lines = c.call.lines();
            let head = format!("    {at}  {}: ", c.tool);
            println!("{head}{}{why}", lines.next().unwrap_or_default());
            for more in lines {
                println!("{:width$}{more}", "", width = head.chars().count());
            }
        }
    }
    let lin = &a.lineage;
    if a.cli != CliKind::Command {
        match &lin.conversation_id {
            Some(id) => println!("  conversation: {id}{}", if lin.resume_verified { " (its resume proven by its harness)" } else { "" }),
            None => println!("  conversation: none yet: it begins afresh at its next start"),
        }
        if !lin.left.is_empty() {
            println!("    {} earlier, the last left by {} ({}): `oa session list {tree} {handle}`", lin.left.len(), lin.left[lin.left.len() - 1].via.said(), ago(lin.left[lin.left.len() - 1].at_ms));
        }
        if let Some(u) = &lin.unsure {
            println!("  conversation unsure ({}): {}", ago(u.at_ms), u.why);
            println!("    its next start asks: `oa session use {tree} {handle} ID` (its record's or the one named), or `--fresh`");
        }
    }
    if let Some(msg) = a.last_message.as_deref().filter(|m| !m.trim().is_empty()) {
        println!("  last said: {}", msg.lines().next().unwrap_or_default());
    }
    0
}

/// A request sent, a message (or a pin's press) whose files were `put` in its agent's own
/// folder first: those taken away again where it is refused, and kept where no answer came,
/// said so (it may have been taken all the same, and them with it: taken away, its agent
/// was told of files that weren't there).
fn send_with_files(sock: &Path, env: &RpcEnvelope, put: Vec<String>) -> Result<olo_armada_proto::RpcReply, String> {
    // An older daemon rejects new enum values and silently ignores the
    // entire effort field of an assist. Check before it can apply half an edit.
    let new_level = |effort| matches!(effort, Some(Effort::Persistent | Effort::Ultra));
    let needs_update = match &env.request {
        Request::VerbSetEffort { effort, .. } => new_level(Some(*effort)),
        Request::AgentSetAdvanced { effort, .. } => effort.is_some(),
        Request::AgentUpsert { manifest, .. } => new_level(manifest.effort),
        Request::TreeCreate { manifest } => manifest.agents.iter().any(|a| new_level(a.effort)) || manifest.templates.iter().any(|t| new_level(t.effort)),
        _ => false,
    };
    if needs_update || matches!(env.request, Request::Port { .. } | Request::VerbGoal { .. }) {
        let status = unix_rpc(sock, &RpcEnvelope { id: env.id, caller: env.caller.clone(), request: Request::DaemonStatus })?;
        if !status.ok {
            return Ok(status);
        }
        let Some(ResponseData::DaemonStatus(host)) = status.data else { return Err("The host did not send its Armada version.".into()) };
        if matches!(env.request, Request::VerbGoal { .. }) {
            if !host.native_goals {
                return Ok(olo_armada_proto::RpcReply::err(env.id, "host_too_old", "Update Olo Agent Armada on the host to use goal commands."));
            }
        } else if matches!(env.request, Request::Port { .. }) {
            if host.ports != olo_armada_proto::ports::VERSION {
                return Ok(olo_armada_proto::RpcReply::err(env.id, "host_too_old", olo_armada_proto::ports::UPDATE));
            }
        } else if host.wire < olo_armada_proto::ASTRA_EFFORTS_WIRE {
            return Ok(olo_armada_proto::RpcReply::err(
                env.id,
                "host_too_old",
                "This host’s Armada is older than Persistent, Ultra and oa assist --effort. Update Olo Agent Armada on the host and try again.",
            ));
        }
    }
    let reply = unix_rpc(sock, env);
    let (tree, handle, what, shows) = match &env.request {
        Request::Send { selector, .. } => {
            let handle = selector.handles.first().cloned().unwrap_or_default();
            (selector.tree_id.clone(), handle.clone(), "message", format!("`oa inbox {} {handle}`", selector.tree_id))
        }
        Request::PinAction { tree_id, attached: Some(attached), .. } => (tree_id.clone(), attached.owner.clone(), "press", format!("`oa pin list {tree_id}`")),
        _ => return reply,
    };
    if put.is_empty() {
        return reply;
    }
    match reply {
        Ok(r) if !r.ok => {
            let take = RpcEnvelope { id: 2, caller: env.caller.clone(), request: Request::PastedRemove { tree_id: tree, handle, names: put, all: false } };
            let _ = unix_rpc(sock, &take);
            Ok(r)
        }
        Err(e) => Err(format!("{e}\nthe {what} may or may not have been taken: its files are in {handle}'s folder ({}); {shows} shows whether it was", put.join(", "))),
        ok => ok,
    }
}

/// `oa screen stop SCREEN…`: each screen asked to stop in turn, what became of each said (the
/// daemon's refusal in its words, one refused not stopping the rest), exit 1 where any was
/// refused. `oa screen list --tree TREE`: the screens of that project's agents alone (the
/// daemon lists a person every project's, and the account's, which are in none).
fn screen_cmd(clean: &[String], json_out: bool) -> i32 {
    let sock = match crate::server::client_socket_path() {
        Ok(sock) => sock,
        Err(why) => {
            eprintln!("error: {why}");
            return 2;
        }
    };
    let caller = local_caller();
    let ask = |request: Request| unix_rpc(&sock, &RpcEnvelope { id: 1, caller: caller.clone(), request });
    if clean[1] == "list" {
        let tree = match flag_val(clean, "--tree") {
            Some(tree) if !tree.is_empty() && !tree.starts_with('-') => tree,
            _ => {
                eprintln!("error: --tree takes a project's id");
                return 2;
            }
        };
        return match ask(Request::ScreenList) {
            Ok(mut reply) if reply.ok => {
                if let Some(ResponseData::Screens(screens)) = reply.data.as_mut() {
                    screens.retain(|s| s.tree_id.as_deref() == Some(tree.as_str()));
                }
                if json_out {
                    println!("{}", serde_json::to_string_pretty(&reply).unwrap_or_default());
                } else if let Some(data) = &reply.data {
                    print_human(data, false, false, None);
                }
                0
            }
            Ok(reply) => {
                eprintln!("error ({}): {}", reply.error_code.as_deref().unwrap_or("error"), reply.error.as_deref().unwrap_or("unknown error"));
                1
            }
            Err(e) => {
                eprintln!("error: {e}");
                1
            }
        };
    }
    let mut refused = false;
    let mut replies = Vec::new();
    for name in &clean[2..] {
        match ask(Request::ScreenStop { screen_id: name.clone() }) {
            Ok(reply) if json_out => {
                refused |= !reply.ok;
                replies.push(reply);
            }
            Ok(reply) if reply.ok => {
                if let Some(data) = &reply.data {
                    print_human(data, false, false, None);
                }
            }
            Ok(reply) => {
                refused = true;
                eprintln!("error ({}): {name}: {}", reply.error_code.as_deref().unwrap_or("error"), reply.error.as_deref().unwrap_or("unknown error"));
            }
            // (No answer: the daemon may have stopped it, and the rest are asked all the same.)
            Err(e) => {
                refused = true;
                eprintln!("error: {name}: {e}");
            }
        }
    }
    if json_out {
        println!("{}", serde_json::to_string_pretty(&replies).unwrap_or_default());
    }
    i32::from(refused)
}

/// `oa session list`: each conversation on a line (the one it resumes marked `*`), its first
/// words under it.
fn print_conversations(list: &[olo_armada_proto::ConversationInfo]) {
    if list.is_empty() {
        println!("no conversation recorded: it begins afresh at its next start");
        return;
    }
    for c in list {
        let what = if c.current {
            "resumes at its next start".to_owned()
        } else if c.reported {
            "its harness says it is in this one, unproven: choose it or another".to_owned()
        } else if let (Some(by), Some(at)) = (c.left_by, c.left_at_ms) {
            format!("left by {} {}", by.said(), ago(at))
        } else {
            "not recorded".to_owned()
        };
        let written = match c.last_written_ms {
            Some(at) if c.there => format!("written {}, {}", ago(at), size_said(c.bytes)),
            _ => "its record isn't there".to_owned(),
        };
        let harness = c.cli.map(|cli| format!("  {}", cli.display_name())).unwrap_or_default();
        println!("{} {}{harness}  {what}  {written}", if c.current { "*" } else { " " }, c.id);
        if let Some(from) = &c.derived_from {
            println!("    begun from {from}{}", c.derived_via.as_deref().filter(|v| !v.is_empty()).map(|v| format!(" ({v})")).unwrap_or_default());
        }
        if let Some(words) = &c.first_words {
            println!("    “{words}”");
        }
        if let Some(path) = &c.transcript_path {
            println!("    transcript: {path}");
        }
        if let Some(path) = &c.plain_copy {
            println!("    plain copy: {path}");
        }
    }
}

fn size_said(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1u64 << 20) as f64),
        b if b >= 1 << 10 => format!("{} KB", b >> 10),
        b => format!("{b} bytes"),
    }
}

/// How Olo's skills stand, as `oa` says it.
fn skills_said(stand: olo_armada_proto::SkillsStand) -> &'static str {
    use olo_armada_proto::SkillsStand;
    match stand {
        SkillsStand::Current => "up to date",
        SkillsStand::Older => "out of date",
        SkillsStand::NotInstalled => "not installed",
        SkillsStand::Own => "your own",
        SkillsStand::Unknown => "not known",
    }
}

/// `oa skill list [--json] | install [CLI...] | show [NAME]`: Olo's skills
/// ([`olo_armada_core::skills`]) where this account's harnesses read them, by its `HOME`
/// and, where it has them, its own `CLAUDE_CONFIG_DIR` and `CODEX_HOME` (an agent's, as at
/// its start). Read and written as whoever runs it, with no daemon: the account's own daemon
/// puts them at each agent's start, and this is for a host it doesn't run on yet, an agent
/// that wants them now, or a look.
fn run_skill(args: &[String]) -> i32 {
    use olo_armada_core::skills;
    const HARNESSES: [CliKind; 4] = [CliKind::Claude, CliKind::Codex, CliKind::Antigravity, CliKind::Pi];
    let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from) else {
        eprintln!("oa skill: HOME isn't set, so there is no home to read skills in");
        return 2;
    };
    let given = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    let carried = skills::carried_for(&home);
    let on_host = |cli: CliKind| olo_armada_core::agy_auth::find_program(&home, cli).is_some();
    match args.first().map(String::as_str) {
        None | Some("list" | "--json") => {
            let rows: Vec<(CliKind, PathBuf, olo_armada_proto::SkillsStand, bool)> = HARNESSES
                .iter()
                .filter_map(|&cli| {
                    let folder = skills::folder(cli, &home, given("CLAUDE_CONFIG_DIR").as_deref())?;
                    Some((cli, folder.clone(), skills::stand(&folder, &carried), on_host(cli)))
                })
                .collect();
            if args.iter().any(|a| a == "--json") {
                let json: Vec<serde_json::Value> = rows.iter().map(|(cli, folder, stand, program)| serde_json::json!({ "cli": cli, "folder": folder, "skills": stand, "program_on_host": program })).collect();
                println!("{}", serde_json::to_string_pretty(&json).unwrap_or_default());
            } else {
                for (cli, folder, stand, program) in rows {
                    let absent = if program { "" } else { "  (its program isn't on this host)" };
                    println!("{:<12} {:<14} {}{absent}", cli.display_name(), skills_said(stand), folder.display());
                }
            }
            0
        }
        Some("install") => {
            let mut clis = Vec::new();
            for a in &args[1..] {
                match CliKind::parse(a).filter(|c| *c != CliKind::Command) {
                    Some(cli) => clis.push(cli),
                    None => {
                        eprintln!("oa skill install: `{a}` isn't a harness (claude, codex, agy, pi)");
                        return 2;
                    }
                }
            }
            if clis.is_empty() {
                clis = HARNESSES.into_iter().filter(|&cli| on_host(cli)).collect();
                if clis.is_empty() {
                    println!("No harness's program is on this host, so nothing was installed. Name one to have its skills all the same: oa skill install claude");
                    return 0;
                }
            }
            // (Each folder once, with the harnesses that read it: Codex, Antigravity and Pi
            // share one.)
            // (A variable that isn't a whole path is read under the harness's own working
            // folder, which needn't be this one: nothing is put for it, and it is said.)
            let mut folders: Vec<(PathBuf, Vec<&str>)> = Vec::new();
            let mut failed = false;
            for cli in clis {
                let (theirs, skipped) = skills::folders(cli, &home, given);
                for var in skipped {
                    eprintln!("{}: its {var} “{}” isn’t a whole path, so nothing was put where it reads skills", cli.display_name(), given(var).unwrap_or_default().display());
                    failed = true;
                }
                for folder in theirs {
                    match folders.iter_mut().find(|(f, _)| *f == folder) {
                        Some((_, who)) => who.push(cli.display_name()),
                        None => folders.push((folder, vec![cli.display_name()])),
                    }
                }
            }
            for (folder, who) in folders {
                let who = who.join(", ");
                match skills::install(&folder, &carried) {
                    Ok(written) if !written.is_empty() => println!("{who}: {} put in {}", written.join(" and "), folder.display()),
                    Ok(_) if skills::stand(&folder, &carried) == olo_armada_proto::SkillsStand::Own => println!("{who}: your own in {}, left alone", folder.display()),
                    Ok(_) => println!("{who}: up to date in {}", folder.display()),
                    Err(why) => {
                        eprintln!("{who}: {why}");
                        failed = true;
                    }
                }
            }
            i32::from(failed)
        }
        Some("show") => {
            let name = args.get(1).map_or(skills::ARMADA.name, String::as_str);
            match [skills::ARMADA, skills::SCREENS].into_iter().find(|s| s.name == name) {
                Some(skill) => {
                    print!("{}", skill.text);
                    0
                }
                None => {
                    eprintln!("oa skill show: Olo has no skill `{name}` (olo-agent-armada, olo-screens)");
                    2
                }
            }
        }
        Some(_) => {
            eprintln!("usage: oa skill list [--json] | install [CLI...] | show [NAME]");
            2
        }
    }
}

/// `oa hook HARNESS`: what a harness's hook says of its agent (its input, JSON), sent on
/// the agent's own socket (`sock`), and what the daemon answers printed for the harness.
/// It can never hang or fail a tool call: whatever goes wrong (no daemon, one handing
/// over, a refusal, input it can't read) and however long anything takes, it ends within
/// [`HOOK_DEADLINE`] (a permission's, which Auto Approve's countdown holds, within
/// [`HOOK_HELD_DEADLINE`]), says nothing and exits 0, and the harness does what it would
/// have without hooks. What it sends is the report's fields the daemon reads, a tool's
/// input left out where it weighs more than [`INPUT_MAX`].
///
/// [`HOOK_DEADLINE`]: olo_armada_core::engine::hooks::HOOK_DEADLINE
/// [`HOOK_HELD_DEADLINE`]: olo_armada_core::engine::hooks::HOOK_HELD_DEADLINE
/// [`INPUT_MAX`]: olo_armada_core::engine::hooks::INPUT_MAX
pub fn run_hook(harness: &str, sock: &std::path::Path) -> i32 {
    use olo_armada_core::engine::hooks::{HOOK_DEADLINE, HOOK_HELD_DEADLINE, INPUT_MAX, PROMPT_MAX, REPORT_FIELDS, REPORT_MAX};
    use std::io::Read;
    use std::sync::atomic::{AtomicBool, Ordering};
    let start = Instant::now();
    let Some(harness) = CliKind::parse(harness) else { return 0 };
    let sock = sock.to_owned();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    // (A permission's answer is held for Auto Approve's countdown: waited for so long. Any
    // other report, as briefly as ever.)
    let held = std::sync::Arc::new(AtomicBool::new(false));
    let is_held = held.clone();
    // (All of it on a thread of its own, waited for until the deadline and no longer: the
    // process ends then, the thread with it.)
    std::thread::spawn(move || {
        let mut input = Vec::new();
        if std::io::stdin().lock().take(REPORT_MAX as u64 + 1).read_to_end(&mut input).is_err() || input.len() > REPORT_MAX {
            return;
        }
        let Ok(serde_json::Value::Object(all)) = serde_json::from_slice::<serde_json::Value>(&input) else { return };
        let mut report: serde_json::Map<String, serde_json::Value> = all.into_iter().filter(|(k, _)| REPORT_FIELDS.contains(&k.as_str())).collect();
        let held = report.get("hook_event_name").and_then(serde_json::Value::as_str) == Some("PermissionRequest");
        is_held.store(held, Ordering::Relaxed);
        let deadline = start + if held { HOOK_HELD_DEADLINE } else { HOOK_DEADLINE };
        if report.get("tool_input").is_some_and(|v| v.to_string().len() > INPUT_MAX) {
            report.insert("tool_input".into(), serde_json::json!({ "_cut": true }));
        }
        // (A prompt's start alone: what the daemon reads of it is whether it is the typed
        // road's own line.)
        if let Some(serde_json::Value::String(prompt)) = report.get_mut("prompt")
            && prompt.len() > PROMPT_MAX
        {
            let mut end = PROMPT_MAX;
            while !prompt.is_char_boundary(end) {
                end -= 1;
            }
            prompt.truncate(end);
        }
        let caller = CallerContext { pid: Some(std::process::id()), ..Default::default() };
        let env = RpcEnvelope { id: 1, caller, request: Request::AgentHook { harness, report: serde_json::Value::Object(report) } };
        let Ok(mut stream) = std::os::unix::net::UnixStream::connect(&sock) else { return };
        let left = deadline.saturating_duration_since(Instant::now()).max(std::time::Duration::from_millis(1));
        let _ = stream.set_read_timeout(Some(left));
        let _ = stream.set_write_timeout(Some(left));
        let Ok(line) = serde_json::to_string(&env) else { return };
        if std::io::Write::write_all(&mut stream, format!("{line}\n").as_bytes()).is_err() {
            return;
        }
        let mut reply = String::new();
        if std::io::BufRead::read_line(&mut std::io::BufReader::new(stream), &mut reply).is_err() {
            return;
        }
        if let Ok(olo_armada_proto::RpcReply { ok: true, data: Some(ResponseData::HookAnswer { stdout: Some(out) }), .. }) = serde_json::from_str(&reply) {
            let _ = tx.send(out);
        }
    });
    let mut said = rx.recv_timeout((start + HOOK_DEADLINE).saturating_duration_since(Instant::now()));
    if said.is_err() && held.load(Ordering::Relaxed) {
        said = rx.recv_timeout((start + HOOK_HELD_DEADLINE).saturating_duration_since(Instant::now()));
    }
    if let Ok(out) = said {
        // (Written, and a closed stdout let be: `println!` panics on one, exit 101, where
        // a hook always exits 0.)
        let _ = std::io::Write::write_all(&mut std::io::stdout().lock(), format!("{out}\n").as_bytes());
    }
    0
}

/// Where a person's message sent with `oa` comes from, as its agent is told ("[Message
/// from ben, sent from the oa command]").
const OA_PLACE: &str = "the oa command";

/// Claude Code's waiting hook (`oa hook claude-wait`), run by it async with `asyncRewake`
/// at its session's start and each turn's end: asks the daemon on the agent's own socket
/// ([`Request::AgentHookWait`]) and waits, as long as it takes, for its answer. Messages:
/// written to stderr, exit 2, and Claude Code wakes the model with them (proven on
/// 2.1.339). Nothing: exit 0, and nothing is shown. A daemon gone mid-wait (an update hands
/// its sockets to the next build) is asked again on the same socket, for a while; once
/// Claude Code that ran it has gone (its parent), it ends at once. At rest it costs
/// nothing: it waits in `poll` on its socket and a pidfd of its parent, with no timer (it
/// woke every 30 s to look for its parent: the lead's review of D, 2026-12-08).
pub fn run_hook_wait(sock: &std::path::Path) -> i32 {
    use std::io::{Read as _, Write as _};
    use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd, RawFd};
    use std::time::Duration;
    // (Its input, Claude Code's report, isn't read: nothing in it is needed, and it fits
    // the pipe.)
    let parent = std::os::unix::process::parent_id();
    // SAFETY: pidfd_open takes a pid and flags, and gives a new descriptor of ours or -1.
    let parent_fd = match unsafe { libc::syscall(libc::SYS_pidfd_open, parent as libc::pid_t, 0) } {
        // SAFETY: a descriptor just opened, owned by nothing else.
        fd if fd >= 0 => Some(unsafe { OwnedFd::from_raw_fd(fd as RawFd) }),
        _ => None,
    };
    let gone = || std::os::unix::process::parent_id() != parent;
    // (Looked at after its pidfd is opened: a parent gone before left its pid to another.)
    if gone() {
        return 0;
    }
    // Waits up to `ms` (-1: without end) for `on` to have something to read, or for Claude
    // Code to go: whether it went. (A kernel with no pidfds, before 5.3: its parent is looked
    // for every 30 s.)
    let went = |on: Option<RawFd>, ms: i32| -> bool {
        let ms = if parent_fd.is_some() { ms } else if !(0..=30_000).contains(&ms) { 30_000 } else { ms };
        let mut fds: Vec<libc::pollfd> = on.into_iter().chain(parent_fd.as_ref().map(|p| p.as_raw_fd())).map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 }).collect();
        // SAFETY: `fds` is a live array of `fds.len()` pollfds.
        while unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, ms) } < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {}
        (parent_fd.is_some() && fds.last().is_some_and(|f| f.revents != 0)) || gone()
    };
    let mut retry_until = Instant::now() + Duration::from_secs(600);
    loop {
        let Ok(mut stream) = std::os::unix::net::UnixStream::connect(sock) else {
            if Instant::now() >= retry_until || went(None, 2000) {
                return 0;
            }
            continue;
        };
        let caller = CallerContext { pid: Some(std::process::id()), ..Default::default() };
        let env = RpcEnvelope { id: 1, caller, request: Request::AgentHookWait { harness: CliKind::Claude } };
        let Ok(line) = serde_json::to_string(&env) else { return 0 };
        if stream.write_all(format!("{line}\n").as_bytes()).is_err() {
            if Instant::now() >= retry_until || went(None, 2000) {
                return 0;
            }
            continue;
        }
        // (Read only as far as there is something: where `poll` comes back with nothing, a
        // kernel with no pidfds looking for its parent, a read waited without end.)
        let _ = stream.set_nonblocking(true);
        let mut reply = Vec::new();
        let answer = loop {
            if went(Some(stream.as_raw_fd()), -1) {
                return 0;
            }
            let mut part = [0u8; 16 * 1024];
            match stream.read(&mut part) {
                Ok(0) => break None,
                Ok(n) => {
                    reply.extend_from_slice(&part[..n]);
                    if let Some(end) = reply.iter().position(|&b| b == b'\n') {
                        reply.truncate(end);
                        break Some(reply);
                    }
                }
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => {}
                Err(_) => break None,
            }
        };
        let Some(reply) = answer else {
            // (The daemon went mid-wait: asked again, for a while.)
            retry_until = Instant::now() + Duration::from_secs(600);
            if went(None, 1000) {
                return 0;
            }
            continue;
        };
        return match serde_json::from_slice(&reply) {
            Ok(olo_armada_proto::RpcReply { ok: true, data: Some(ResponseData::HookAnswer { stdout: Some(out) }), .. }) => {
                let _ = std::io::stderr().lock().write_all(format!("{out}\n").as_bytes());
                2
            }
            _ => 0,
        };
    }
}

fn run_daemon_cmd(args: &[String]) -> i32 {
    let state_dir = flag_val(args, "--state-dir").map(PathBuf::from).unwrap_or_else(default_state_dir);
    let sock_path = flag_val(args, "--sock").map(PathBuf::from).unwrap_or_else(|| state_dir.join(olo_armada_proto::SOCKET_NAME));
    match run_daemon(state_dir, sock_path) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("olo-armadad: {e}");
            1
        }
    }
}

fn run_quic_bridge_cmd(args: &[String]) -> i32 {
    let sock = flag_val(args, "--sock").map(PathBuf::from).unwrap_or_else(default_socket_path);
    let user = flag_val(args, "--user").unwrap_or_else(|| "operator".into());
    let email = flag_val(args, "--email").unwrap_or_default();
    let display = flag_val(args, "--name").unwrap_or_else(|| user.clone());
    let key_fp = flag_val(args, "--key-fp");
    let bind = flag_val(args, "--bind");
    match run_quic_bridge(sock, user, email, display, key_fp, bind) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("quic-bridge: {e}");
            1
        }
    }
}

/// `olo-armadad bridge MODE [--sock PATH] [--bind ADDR]`: a bridge a person's app starts
/// on this host over SSH, told who the person is in its first line of input
/// ([`crate::stdio_bridge::read_hello`]), never on its command line, where every account
/// here reads it. MODE `quic` is `quic-bridge`'s, any other `stdio-bridge --mode`'s; the
/// person known as from their flags, which an older app still gives those two.
fn run_bridge_cmd(args: &[String]) -> i32 {
    let modes = || format!("quic, {}", crate::stdio_bridge::MODES.join(", "));
    let Some(mode) = args.first().filter(|m| m.as_str() == "quic" || crate::stdio_bridge::MODES.contains(&m.as_str())).cloned() else {
        eprintln!("olo-armadad bridge: say its mode: {}", modes());
        return 2;
    };
    let rest = &args[1..];
    let sock = flag_val(rest, "--sock").map(PathBuf::from).unwrap_or_else(default_socket_path);
    let hello = match crate::stdio_bridge::read_hello() {
        Ok(hello) => hello,
        Err(why) => {
            eprintln!("olo-armadad bridge: {why}: nothing served");
            return 2;
        }
    };
    let user = if hello.handle.is_empty() { "operator".to_owned() } else { hello.handle };
    let display = if hello.name.is_empty() { user.clone() } else { hello.name };
    let served = if mode == "quic" {
        run_quic_bridge(sock, user, hello.email, display, hello.key_fp, flag_val(rest, "--bind"))
    } else {
        run_stdio_bridge(sock, &mode, user, hello.email, display, hello.key_fp, hello.writer)
    };
    match served {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("olo-armadad bridge {mode}: {e}");
            1
        }
    }
}

fn run_stdio_bridge_cmd(args: &[String]) -> i32 {
    let sock = flag_val(args, "--sock").map(PathBuf::from).unwrap_or_else(default_socket_path);
    let mode = flag_val(args, "--mode").unwrap_or_else(|| "rpc".into());
    let user = flag_val(args, "--user").unwrap_or_else(|| "operator".into());
    let email = flag_val(args, "--email").unwrap_or_default();
    let display = flag_val(args, "--name").unwrap_or_else(|| user.clone());
    let key_fp = flag_val(args, "--key-fp");
    let writer = flag_val(args, "--writer");
    match run_stdio_bridge(sock, &mode, user, email, display, key_fp, writer) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("stdio-bridge: {e}");
            1
        }
    }
}

fn run_setup_host_cmd(args: &[String]) -> i32 {
    let user = flag_val(args, "--user").unwrap_or_else(|| DEFAULT_HOST_USER.into());
    let bin = flag_val(args, "--bin").unwrap_or_else(|| std::env::current_exe().map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|_| "/usr/local/bin/olo-armadad".into()));
    // (Its account's passwordless sudo, given before Ben's E5: refused, and why.)
    if args.iter().any(|a| a == "--allow-sudo") {
        eprintln!("oa daemon setup-host: --allow-sudo is no more: with no sandbox, every agent the account runs would be root. For containers, Set Up's \"Let agents here run containers\" in Olo Agent Armada; to take back what an earlier setup gave, Set Up Again there, with \"Take back olo-agent-armada\u{2019}s passwordless sudo\" ticked.");
        return 2;
    }
    let dry_run = args.iter().any(|a| a == "--dry-run");
    let mut keys = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--pubkey" && i + 1 < args.len() {
            keys.push(format_authorized_key(&args[i + 1], None));
            i += 2;
        } else if args[i] == "--verified-pubkey" && i + 2 < args.len() {
            keys.push(format_authorized_key(&args[i + 2], Some(&args[i + 1])));
            i += 3;
        } else {
            i += 1;
        }
    }
    match setup_host(&user, &keys, &bin, dry_run) {
        Ok(msg) => {
            println!("{msg}");
            0
        }
        Err(e) => {
            eprintln!("setup-host failed: {e}");
            1
        }
    }
}

/// Who this `oa` is to the daemon: the account's user, and the agent and tree its
/// environment names (the daemon judges what it may by its socket, not by these).
pub(crate) fn local_caller() -> CallerContext {
    let uid = unsafe { libc::getuid() };
    let handle = std::env::var("USER").unwrap_or_else(|_| format!("uid-{uid}"));
    CallerContext {
        user: Some(UserIdentity { handle: handle.clone(), email: String::new(), display_name: handle, auth_level: AuthLevel::LocalPeer { uid } }),
        harness_session_id: std::env::var(ENV_SESSION).ok().filter(|s| !s.is_empty()),
        agent_hint: std::env::var(ENV_AGENT).ok().filter(|s| !s.is_empty()),
        tree_hint: std::env::var(ENV_TREE).ok().filter(|s| !s.is_empty()),
        pid: Some(std::process::id()),
        screen_token: std::env::var("OLO_ARMADA_SCREEN_TOKEN").ok().filter(|s| !s.is_empty()),
        ..Default::default()
    }
}

fn tree_action(verb: &str, args: &[String]) -> Result<Request, String> {
    let Some((tree, words)) = args.split_first().filter(|(t, _)| !t.trim().is_empty() && !t.starts_with("--")) else {
        return Err("missing TREE".into());
    };
    let mut flags = vec!["--tag"];
    if verb != "up" {
        flags.extend(["--provider", "--account", "--handles", "--message"]);
    }
    match verb {
        "up" => flags.push("--stagger-ms"),
        "restore" => flags.extend(["--stagger-ms", "--swap"]),
        _ => flags.push("--timeout"),
    }
    let repeated: &[&str] = if verb == "up" { &[] } else { &["--handle"] };
    let Given { mut once, mut many } = options_given(words, &flags, repeated, &[])?;
    for (flag, value) in &once {
        if value.trim().is_empty() {
            return Err(format!("{flag} needs a value"));
        }
    }
    let number = |flag: &str| once.get(flag).map_or(Ok(None), |v| whole::<u64>(flag, &[v]));
    let stagger_ms = number("--stagger-ms")?;
    let timeout_secs = number("--timeout")?.unwrap_or(120);
    let tag = once.remove("--tag");
    if verb == "up" {
        return Ok(Request::TreeUp { tree_id: tree.clone(), tag, stagger_ms });
    }

    // An empty handle list would select the whole project.
    let mut handles = many.remove("--handle").unwrap_or_default();
    if let Some(list) = once.remove("--handles") {
        handles.extend(list.split(',').map(|h| h.trim().to_owned()));
    }
    if handles.iter().any(|h| h.trim().is_empty() || h.contains(',') || h.starts_with("--")) {
        return Err("Give one name per --handle or a comma-separated list with --handles".into());
    }
    let selector = TargetSelector { tree_id: tree.clone(), handles, tag, provider: once.remove("--provider"), provider_account: once.remove("--account"), ..Default::default() };
    let message = once.remove("--message");
    if verb != "restore" {
        return Ok(Request::TreeDrain { selector, pause_only: verb == "pause", timeout_secs, message });
    }
    let mut swap_account = BTreeMap::new();
    if let Some(pair) = once.remove("--swap") {
        let Some((old, new)) = pair.split_once('=').filter(|(old, new)| !old.trim().is_empty() && !new.trim().is_empty() && !new.contains('=')) else {
            return Err("--swap takes OLD=NEW".into());
        };
        swap_account.insert(old.to_owned(), new.to_owned());
    }
    Ok(Request::TreeRestore { selector, swap_account, stagger_ms, message })
}

#[path = "integrations.rs"]
mod integrations;

pub(crate) fn parse_request(args: &[String]) -> Result<Request, String> {
    let a = |i: usize| args.get(i).map(String::as_str);
    match a(0) {
        Some("mcp" | "skill") => integrations::parse(args),
        Some("port") => {
            use olo_armada_proto::ports::Change;
            let port = |s: &str| s.parse::<u16>().map_err(|_| "Give a port number from 1024 to 65535.");
            let (tree, change) = match args {
                [_, verb, tree, n, opt, to] if verb == "forward" && opt == "--to" => (tree, Change::Forward { port: port(n)?, to: to.clone() }),
                [_, verb, tree] if verb == "list" => (tree, Change::List),
                [_, verb, tree, id, opt, n] if verb == "edit" && opt == "--port" => (tree, Change::Edit { id: id.clone(), port: port(n)? }),
                [_, verb, tree, id] if verb == "remove" => (tree, Change::Remove { id: id.clone() }),
                _ => return Err("Use oa port forward TREE PORT --to PERSON, list TREE, edit TREE ID --port N or remove TREE ID.".into()),
            };
            Ok(Request::Port { tree_id: tree.clone(), change })
        }
        Some("status") => Ok(Request::DaemonStatus),
        Some("temp") => match a(1) {
            None => Ok(Request::TempUsage),
            Some("clean") => {
                let given = options_of(&args[2..], &["--days"], &[])?;
                let days = given.get("--days").ok_or("usage: oa temp clean --days N (0 keeps everything)")?;
                Ok(Request::TempClean { days: days.parse().map_err(|_| format!("--days needs a whole number of days, not `{days}`"))? })
            }
            _ => Err("usage: oa temp, or oa temp clean --days N".into()),
        },
        Some("path-limits") => match a(1) {
            Some("remove") => Ok(Request::PathLimitsRemove),
            _ => Err("usage: oa path-limits remove".into()),
        },
        Some("who") => match (a(1), a(2)) {
            (Some(tree), None) if !tree.starts_with('-') => Ok(Request::PeopleHere { tree_id: tree.into() }),
            _ => Err("usage: oa who TREE [--json]".into()),
        },
        Some("whoami") => Ok(Request::WhoAmI { harness_session_id: std::env::var(ENV_SESSION).ok(), pid: Some(std::process::id()), agent_hint: std::env::var(ENV_AGENT).ok() }),
        Some("daemon") => match a(1) {
            Some("status") => Ok(Request::DaemonStatus),
            Some("hold") => {
                let until = i64::try_from(number::<u64>(args, "--until")?.ok_or("missing --until <epoch_ms>")?).map_err(|_| "--until takes a time in milliseconds since 1970".to_owned())?;
                Ok(Request::DaemonHold { until_epoch_ms: Some(until), reason: flag_val(args, "--reason") })
            }
            Some("unhold") => Ok(Request::DaemonHold { until_epoch_ms: None, reason: None }),
            _ => Err("usage: oa daemon start|status|hold|unhold|setup-host".into()),
        },
        Some("project") => {
            const USAGE: &str = "usage: oa project list | create NAME --folder DIR [--make-folder] | rename TREE NAME | folder TREE DIR [--make-folder]";
            let named = |i: usize| a(i).filter(|w| !w.starts_with("--")).map(str::to_owned).ok_or(USAGE);
            let make_folder = args.iter().any(|x| x == "--make-folder");
            match a(1) {
                Some("list") | None => Ok(Request::TreeList),
                Some("create") => Ok(Request::ProjectCreate { name: named(2)?, root_cwd: flag_val(args, "--folder").ok_or(USAGE)?, make_folder }),
                Some("rename") => Ok(Request::ProjectEdit { tree_id: named(2)?, name: Some(named(3)?), root_cwd: None, make_folder: false }),
                Some("folder") => Ok(Request::ProjectEdit { tree_id: named(2)?, name: None, root_cwd: Some(named(3)?), make_folder }),
                _ => Err(USAGE.into()),
            }
        }
        Some("tree") => match a(1) {
            Some("list") => Ok(Request::TreeList),
            Some("create") => {
                let file = a(2).ok_or("usage: oa tree create FILE.toml|json")?;
                let raw = std::fs::read_to_string(file).map_err(|e| format!("read {file}: {e}"))?;
                let manifest: TreeManifest =
                    if file.ends_with(".json") { serde_json::from_str(&raw).map_err(|e| format!("parse JSON: {e}"))? } else { toml::from_str(&raw).map_err(|e| format!("parse TOML: {e}"))? };
                Ok(Request::TreeCreate { manifest })
            }
            Some("get") => Ok(Request::TreeGet { tree_id: a(2).ok_or("missing TREE")?.into() }),
            Some("export") => Ok(Request::TreeExport { tree_id: a(2).ok_or("missing TREE")?.into() }),
            Some(verb @ ("up" | "pause" | "drain" | "restore")) => tree_action(verb, &args[2..]),
            Some("adopt") => {
                Ok(Request::TreeAdopt { tree_id: a(2).ok_or("missing TREE")?.into(), new_owner_handle: a(3).ok_or("missing HANDLE")?.into(), from_fork: args.iter().any(|x| x == "--from-fork") })
            }
            _ => Err("usage: oa tree list|create|get|export|up|adopt|pause|drain|restore".into()),
        },
        Some("list") => Ok(Request::AgentList { tree_id: flag_val(args, "--tree"), tag: flag_val(args, "--tag"), include_screens: false }),
        Some("agent") if a(1) == Some("show") => Ok(ShowTarget::parse(&args[2..])?.request()),
        Some("agent") if a(1) == Some("add") || a(1) == Some("upsert") => agent_add(&args[2..]),
        Some("agent") if a(1) == Some("set") => agent_set(&args[2..]),
        Some("lead") if a(1) == Some("launch") => {
            let tree_id = a(2).ok_or("missing TREE")?;
            let handle = flag_val(args, "--handle").unwrap_or_else(|| "lead".into());
            let cli = flag_val(args, "--cli").and_then(|s| CliKind::parse(&s)).unwrap_or(CliKind::Claude);
            let cwd = flag_val(args, "--cwd").unwrap_or_else(|| ".".into());
            let mut m = AgentManifest::minimal(tree_id, &handle, cli, &cwd);
            m.role = Some("lead".into());
            m.model = flag_val(args, "--model");
            if args.last().is_some_and(|a| a == "--effort") {
                return Err("oa lead launch --effort needs a level".into());
            }
            m.effort = flag_val(args, "--effort").as_deref().map(parse_effort).transpose()?;
            m.policy.full_permissions = args.iter().any(|x| x == "--full-permissions");
            m.policy.auto_approve = args.iter().any(|x| x == "--auto-approve");
            m.policy.keep_going = args.iter().any(|x| x == "--keep-going");
            Ok(Request::AgentUpsert { manifest: m, start_now: true })
        }
        Some("assist") => {
            let tree_id = a(1).ok_or("missing TREE")?.to_owned();
            let handle = a(2).ok_or("missing HANDLE")?.to_owned();
            // (The settings that take effect without a restart, through the request the app's
            // Advanced… window uses: `--message` alone with them.)
            let (model, token_pool) = (flag_val(args, "--model"), flag_val(args, "--token-pool"));
            let effort = flag_val(args, "--effort");
            if args.iter().any(|a| a == "--effort") && effort.is_none() {
                return Err("oa assist --effort needs a level or default".into());
            }
            if let Some(level) = effort.as_deref().filter(|e| *e != "default") {
                parse_effort(level)?;
            }
            let number = |flag: &str, unit: &str| -> Result<Option<u32>, String> {
                flag_val(args, flag).map(|v| v.trim_end_matches(unit).parse::<u32>().map_err(|_| format!("{flag} takes a whole number, not `{v}`"))).transpose()
            };
            let (after, row, approve_after) = (number("--keep-going-after", "m")?, number("--keep-going-row", "")?, number("--auto-approve-after", "s")?);
            let kept_prompt = flag_val(args, "--kept-prompt").map(|v| olo_armada_proto::KeptPrompt::parse(&v).ok_or("--kept-prompt takes no, yes or leave")).transpose()?;
            let switches = ["--auto-approve", "--keep-going", "--full-permissions", "--account-mcp"].iter().any(|f| args.iter().any(|x| x == f));
            let settings = model.is_some() || effort.is_some() || token_pool.is_some() || after.is_some() || row.is_some() || approve_after.is_some() || kept_prompt.is_some();
            if settings || (!switches && flag_val(args, "--message").is_some()) {
                if switches {
                    return Err("give --model, --effort, --token-pool, --keep-going-after, --keep-going-row, --auto-approve-after and --kept-prompt apart from --auto-approve, --keep-going, --full-permissions and --account-mcp: one `oa assist` each".into());
                }
                let allow_token_pool = match token_pool.as_deref() {
                    None => None,
                    Some(v) => Some(parse_on_off(v).ok_or("--token-pool takes on or off")?),
                };
                return Ok(Request::AgentSetAdvanced {
                    tree_id,
                    handle,
                    keep_going_message: flag_val(args, "--message"),
                    model: model.map(|m| if m == "default" { String::new() } else { m }),
                    effort,
                    allow_token_pool,
                    keep_going_after_minutes: after,
                    keep_going_in_a_row: row,
                    auto_approve_after_secs: approve_after,
                    kept_prompt,
                });
            }
            Ok(Request::AgentSetAssist {
                tree_id,
                handle,
                auto_approve: flag_val(args, "--auto-approve").and_then(|s| parse_on_off(&s)),
                keep_going: flag_val(args, "--keep-going").and_then(|s| parse_on_off(&s)),
                full_permissions: flag_val(args, "--full-permissions").and_then(|s| parse_on_off(&s)),
                keep_going_message: flag_val(args, "--message"),
                account_mcp: match flag_val(args, "--account-mcp") {
                    Some(v) => Some(parse_on_off(&v).ok_or("--account-mcp is on or off")?),
                    None => None,
                },
            })
        }
        Some("start") => Ok(Request::AgentStart { tree_id: a(1).ok_or("missing TREE")?.into(), handle: a(2).ok_or("missing HANDLE")?.into() }),
        Some("stop") => Ok(Request::AgentStop { tree_id: a(1).ok_or("missing TREE")?.into(), handle: a(2).ok_or("missing HANDLE")?.into(), tree_subtree: args.iter().any(|x| x == "--tree") }),
        Some("fork") => Ok(Request::AgentFork { tree_id: a(1).ok_or("missing TREE")?.into(), handle: a(2).ok_or("missing HANDLE")?.into(), new_handle: flag_val(args, "--as") }),
        Some("read") => Ok(Request::AgentRead {
            tree_id: a(1).ok_or("missing TREE")?.into(),
            handle: a(2).ok_or("missing HANDLE")?.into(),
            lines: number(args, "--lines")?.unwrap_or(120),
            raw: args.iter().any(|x| x == "--raw"),
        }),
        Some("ack-drain") => Ok(Request::AgentAckDrain { tree_id: a(1).ok_or("missing TREE")?.into(), handle: a(2).ok_or("missing HANDLE")?.into() }),
        Some("wait-state") => {
            let ws_raw = a(3).ok_or("missing STATE")?;
            let wait_state = if ws_raw == "working" {
                WaitState::Working
            } else if ws_raw == "waiting-for-lead" {
                WaitState::WaitingForLead
            } else if ws_raw == "waiting-for-checks" {
                WaitState::WaitingForChecks
            } else if let Some(lane) = ws_raw.strip_prefix("waiting-for-lane:") {
                WaitState::WaitingForLane(lane.to_owned())
            } else {
                WaitState::Custom(ws_raw.to_owned())
            };
            Ok(Request::AgentSetWaitState { tree_id: a(1).ok_or("missing TREE")?.into(), handle: a(2).ok_or("missing HANDLE")?.into(), wait_state })
        }
        Some("status-note") => Ok(Request::AgentSetStatusNote { tree_id: a(1).ok_or("missing TREE")?.into(), handle: a(2).ok_or("missing HANDLE")?.into(), note: a(3).map(str::to_owned) }),
        Some("session") if a(1) == Some("use") => {
            let fresh = args.iter().any(|x| x == "--fresh");
            let chosen = a(4).filter(|w| !w.starts_with("--")).map(str::to_owned);
            if fresh == chosen.is_some() {
                return Err("give the conversation's ID, or --fresh for none: one of them".into());
            }
            Ok(Request::SessionUse { tree_id: a(2).ok_or("missing TREE")?.into(), handle: a(3).ok_or("missing HANDLE")?.into(), conversation_id: chosen, conversation_cli: None })
        }
        Some("session") if a(1) == Some("list") => Ok(Request::SessionList { tree_id: a(2).ok_or("missing TREE")?.into(), handle: a(3).ok_or("missing HANDLE")?.into() }),
        Some("session") if a(1) == Some("import") => Ok(Request::SessionImport {
            tree_id: a(2).ok_or("missing TREE")?.into(),
            handle: a(3).ok_or("missing HANDLE")?.into(),
            cli: flag_val(args, "--cli").and_then(|s| CliKind::parse(&s)).ok_or("missing --cli")?,
            source_home: flag_val(args, "--from-home").ok_or("missing --from-home")?,
            conversation_id: flag_val(args, "--id").ok_or("missing --id")?,
            source_cwd: flag_val(args, "--cwd").ok_or("missing --cwd")?,
            target_cwd: flag_val(args, "--target-cwd"),
        }),
        Some("watch") => Ok(Request::Watch {
            tree_id: a(1).ok_or("missing TREE")?.into(),
            since: number(args, "--since")?,
            role_cursor: flag_val(args, "--role"),
            kinds: crate::cli_wait::kinds_of(&flag_vals(args, "--kind"))?,
            timeout_secs: number(args, "--timeout")?.unwrap_or(60),
            limit: number(args, "--limit")?.unwrap_or(100),
            ack_seq: number(args, "--ack")?,
            auto_ack: args.iter().any(|x| x == "--auto-ack"),
            handles: flag_vals(args, "--handle"),
            full: args.iter().any(|x| x == "--full"),
        }),
        Some("wait") => crate::cli_wait::parse(&args[1..]),
        Some("last") => Ok(Request::Last { tree_id: a(1).ok_or("usage: oa last TREE HANDLE")?.into(), handle: a(2).ok_or("usage: oa last TREE HANDLE")?.into() }),
        // (What a lead tried first, for what is `oa watch` and `oa wait`.)
        Some("events") => Err("a tree's events are `oa watch TREE`; to wait for agents' news, `oa wait TREE [HANDLE...]`".into()),
        Some("send") => {
            let tree_id = a(1).ok_or("missing TREE")?.to_owned();
            let mut tag: Option<String> = None;
            let mut pin = false;
            let mut file: Option<String> = None;
            let mut positionals: Vec<String> = Vec::new();
            let mut attach: Vec<String> = Vec::new();
            let mut i = 2;
            while i < args.len() {
                if args[i] == "--attach" {
                    attach.push(args.get(i + 1).filter(|p| !p.starts_with("--")).ok_or("--attach takes a file's PATH")?.clone());
                    i += 2;
                } else if args[i] == "--tag" && i + 1 < args.len() {
                    tag = Some(args[i + 1].clone());
                    i += 2;
                } else if args[i] == "--pin" {
                    pin = true;
                    i += 1;
                } else if args[i] == "--file" && i + 1 < args.len() {
                    file = Some(args[i + 1].clone());
                    i += 2;
                } else if args[i] == "--" {
                    positionals.extend(args[i + 1..].iter().cloned());
                    break;
                } else {
                    positionals.push(args[i].clone());
                    i += 1;
                }
            }
            // (Files go to one agent, its words after its handle, if any: the files' local
            // paths are put in its folder, and named by what the host answers, as `run` does.)
            if !attach.is_empty() {
                if tag.is_some() || pin || positionals.is_empty() || positionals.len() > 2 {
                    return Err("usage: oa send TREE HANDLE [TEXT] --attach PATH… (to one agent, never pinned)".into());
                }
                let text = match &file {
                    Some(path) => words_of_file(path)?,
                    None => positionals.get(1).cloned().unwrap_or_default(),
                };
                let uid = unsafe { libc::getuid() };
                let user_h = std::env::var("USER").unwrap_or_else(|_| "operator".into());
                let envelope = MessageEnvelope::Human { user: UserIdentity { handle: user_h.clone(), email: String::new(), display_name: user_h, auth_level: AuthLevel::LocalPeer { uid } }, place: None };
                let selector = TargetSelector { tree_id, handles: vec![positionals[0].clone()], ..Default::default() };
                return Ok(Request::Send { selector, text, envelope, pin: false, place: Some(OA_PLACE.into()), about: None, files: attach });
            }
            let text = match file {
                Some(path) => words_of_file(&path)?,
                None => positionals.pop().ok_or("missing TEXT or --file PATH")?,
            };
            let handles = if tag.is_some() { Vec::new() } else { positionals };
            let uid = unsafe { libc::getuid() };
            let user_h = std::env::var("USER").unwrap_or_else(|_| "operator".into());
            let envelope = MessageEnvelope::Human { user: UserIdentity { handle: user_h.clone(), email: String::new(), display_name: user_h, auth_level: AuthLevel::LocalPeer { uid } }, place: None };
            // (A person's said to the agent as sent from here; an agent's is its own.)
            Ok(Request::Send { selector: TargetSelector { tree_id, handles, tag, ..Default::default() }, text, envelope, pin, place: Some(OA_PLACE.into()), about: None, files: Vec::new() })
        }
        Some("tell") => {
            let target = a(1).ok_or("usage: oa tell TREE/HANDLE TEXT")?;
            let (target_tree, target_handle) = target.split_once('/').ok_or("target must be TREE/HANDLE")?;
            let text = if let Some(fp) = flag_val(args, "--file") { words_of_file(&fp)? } else { a(2).filter(|t| !t.starts_with("--")).ok_or("missing TEXT or --file PATH")?.to_owned() };
            let sender_agent = std::env::var(ENV_AGENT).unwrap_or_else(|_| "cli".into());
            let sender_tree = std::env::var(ENV_TREE).unwrap_or_else(|_| target_tree.to_owned());
            let sender_session_id = std::env::var(ENV_SESSION).unwrap_or_default();
            let envelope = if let Some(person) = flag_val(args, "--relayed-from") {
                MessageEnvelope::Relayed { original_person: person, via_agent: sender_agent, via_session_id: sender_session_id }
            } else {
                MessageEnvelope::Peer { sender_agent, sender_tree, sender_session_id, msg_id: new_id(), reply_to: flag_val(args, "--reply-to") }
            };
            Ok(Request::Tell {
                target_tree: target_tree.to_owned(),
                target_handle: target_handle.to_owned(),
                target_session_id: flag_val(args, "--reply-to"),
                text,
                envelope,
                place: Some(OA_PLACE.into()),
            })
        }
        Some("inbox") => {
            if let Some(at) = args.iter().position(|x| x == "--id") {
                Ok(Request::InboxGet { tree_id: a(1).ok_or("missing TREE")?.into(), handle: a(2).ok_or("missing HANDLE")?.into(), item_id: args.get(at + 1).ok_or("--id needs an ID")?.clone() })
            } else if a(1) == Some("unpin") {
                Ok(Request::InboxUnpin { tree_id: a(2).ok_or("missing TREE")?.into(), handle: a(3).ok_or("missing HANDLE")?.into(), item_id: a(4).ok_or("missing ITEM_ID")?.into() })
            } else {
                Ok(Request::InboxList { tree_id: a(1).ok_or("missing TREE")?.into(), handle: a(2).ok_or("missing HANDLE")?.into(), pinned_only: args.iter().any(|x| x == "--pinned") })
            }
        }
        Some("reminder") => {
            let (tree_id, handle) = (a(2).ok_or("missing TREE")?.to_owned(), a(3).ok_or("missing HANDLE")?.to_owned());
            // (The words from `at` on: one TEXT or `--file PATH`, and `--now` where it's
            // taken, in any order. "--now" before the words read as no words given.)
            let words = |at: usize, now_taken: bool| -> Result<(String, bool), String> {
                let (mut text, mut file, mut now) = (None, None, false);
                let mut rest = args.iter().skip(at);
                while let Some(word) = rest.next() {
                    match word.as_str() {
                        "--now" if now_taken => now = true,
                        "--file" => file = Some(rest.next().filter(|p| !p.starts_with("--")).ok_or("--file needs a PATH")?.clone()),
                        // (Words that begin so are taken for an option: in a file they're words.)
                        w if w.starts_with("--") => {
                            return Err(format!("`{w}` isn’t an option here ({}): give words that begin with “--” in a file, with --file PATH", if now_taken { "--file or --now" } else { "--file" }));
                        }
                        _ if text.is_some() => return Err("one TEXT: quote words with spaces in them".into()),
                        _ => text = Some(word.clone()),
                    }
                }
                let text = match (text, file) {
                    (Some(text), None) => text,
                    (None, Some(fp)) => words_of_file(&fp)?,
                    (Some(_), Some(_)) => return Err("TEXT or --file, not both".into()),
                    (None, None) => return Err("missing TEXT or --file".into()),
                };
                Ok((text, now))
            };
            let item_id = || a(4).map(str::to_owned).ok_or("missing ID");
            // (Always one: TREE and HANDLE after it were asked for above.)
            match a(1).unwrap_or_default() {
                "list" => Ok(Request::InboxList { tree_id, handle, pinned_only: true }),
                "add" => {
                    let (text, give_now) = words(4, true)?;
                    Ok(Request::ReminderAdd { tree_id, handle, text, give_now, place: Some(OA_PLACE.into()) })
                }
                "edit" => Ok(Request::ReminderEdit { tree_id, handle, item_id: item_id()?, text: words(5, false)?.0 }),
                "rm" => Ok(Request::ReminderRemove { tree_id, handle, item_id: item_id()? }),
                "give" => Ok(Request::ReminderGive { tree_id, handle, item_id: item_id()? }),
                other => Err(format!("unknown `oa reminder {other}`: list, add, edit, rm or give")),
            }
        }
        Some("approve") => {
            let mut reason = None;
            let mut options = args.iter().skip(5);
            while let Some(option) = options.next() {
                if option == "--reason" {
                    if reason.is_some() {
                        return Err("Give --reason only once.".into());
                    }
                    let text = options.next().ok_or("Give text after --reason.")?;
                    if text.trim().is_empty() || matches!(text.as_str(), "--allow-mode-change" | "--reason") || text.starts_with("--reason=") {
                        return Err("Give text after --reason.".into());
                    }
                    reason = Some(text.clone());
                } else if option.starts_with("--reason=") {
                    return Err("Use --reason TEXT with a space before the text.".into());
                }
            }
            Ok(Request::Approve {
                tree_id: a(1).ok_or("missing TREE")?.into(),
                handle: a(2).ok_or("missing HANDLE")?.into(),
                approval_id: a(3).ok_or("missing APPROVAL_ID")?.into(),
                choice_index: whole("CHOICE", &a(4).into_iter().collect::<Vec<_>>())?.ok_or("missing CHOICE index")?,
                allow_mode_change: args.iter().any(|x| x == "--allow-mode-change"),
                reason,
            })
        }
        Some("answer") => Ok(Request::AnswerQuestion {
            tree_id: a(1).ok_or("missing TREE")?.into(),
            handle: a(2).ok_or("missing HANDLE")?.into(),
            question_id: a(3).ok_or("missing QUESTION_ID")?.into(),
            answer: match flag_val(args, "--file") {
                Some(fp) => words_of_file(&fp)?,
                None => a(4).filter(|t| !t.starts_with("--")).ok_or("missing TEXT or --file PATH")?.into(),
            },
        }),
        Some("slow-menu") => {
            Ok(Request::SlowMenuAction { tree_id: a(1).ok_or("missing TREE")?.into(), handle: a(2).ok_or("missing HANDLE")?.into(), keep_waiting: !args.iter().any(|x| x == "--switch-faster") })
        }
        Some("key") => Ok(Request::SendKey {
            tree_id: a(1).ok_or("missing TREE")?.into(),
            handle: a(2).ok_or("missing HANDLE")?.into(),
            key: a(3).ok_or("missing KEY (enter|esc|tab|shift-left|y|2|ctrl-c...)")?.into(),
        }),
        Some("goal") => {
            use olo_armada_proto::GoalAction;
            let usage = "usage: oa goal set|update TREE HANDLE TEXT|--file PATH, or oa goal clear|show TREE HANDLE";
            let [_, op, tree_id, handle, rest @ ..] = args else { return Err(usage.into()) };
            let action = match op.as_str() {
                "show" if rest.is_empty() => GoalAction::Show,
                "clear" if rest.is_empty() => GoalAction::Clear,
                "set" | "update" => {
                    let text = match rest {
                        [line] if !line.starts_with("--") => line.clone(),
                        [flag, path] if flag == "--file" => {
                            let mut text = words_of_file(path)?;
                            if text.ends_with('\n') {
                                text.pop();
                                if text.ends_with('\r') {
                                    text.pop();
                                }
                            }
                            text
                        }
                        _ => return Err(usage.into()),
                    };
                    if !GoalAction::valid_text(&text) {
                        return Err("Give one line of up to 512 bytes. A goal cannot be a control command.".into());
                    }
                    if op == "set" { GoalAction::Set { text } } else { GoalAction::Update { text } }
                }
                _ => return Err(usage.into()),
            };
            Ok(Request::VerbGoal { tree_id: tree_id.clone(), handle: handle.clone(), expected_pty: None, action })
        }
        Some("verb") => {
            let tree_id = a(1).ok_or("missing TREE")?.to_owned();
            let handle = a(2).ok_or("missing HANDLE")?.to_owned();
            match a(3) {
                Some("compact") => Ok(Request::VerbCompact { tree_id, handle }),
                Some("set-effort") => {
                    let eff = a(4).ok_or("set-effort needs low, medium, high, xhigh, persistent, max or ultra")?;
                    let eff = parse_effort(eff)?;
                    Ok(Request::VerbSetEffort { tree_id, handle, effort: eff })
                }
                Some("context") => Ok(Request::VerbContext { tree_id, handle }),
                _ => Err("usage: oa verb TREE HANDLE compact|set-effort LEVEL|context".into()),
            }
        }
        Some("file") => {
            let tree_id = a(2).map(str::to_owned).ok_or("missing TREE")?;
            match a(1) {
                Some("list" | "ls") => Ok(Request::DeliveryList { tree_id }),
                Some("rm") if args.len() > 3 => Ok(Request::DeliveryRemove { tree_id, item_ids: args[3..].to_vec() }),
                Some("pasted") => {
                    let handle = a(3).filter(|h| !h.starts_with("--")).map(str::to_owned).ok_or("missing HANDLE")?;
                    let all = args.iter().any(|x| x == "--all");
                    let names: Vec<String> = args.iter().skip_while(|x| *x != "--rm").skip(1).take_while(|x| !x.starts_with("--")).cloned().collect();
                    let rm = args.iter().any(|x| x == "--rm");
                    match (rm, all) {
                        (false, false) => Ok(Request::PastedList { tree_id, handle }),
                        (true, false) if !names.is_empty() => Ok(Request::PastedRemove { tree_id, handle, names, all: false }),
                        (false, true) => Ok(Request::PastedRemove { tree_id, handle, names: Vec::new(), all: true }),
                        _ => Err("usage: oa file pasted TREE HANDLE [--rm NAME… | --all]".into()),
                    }
                }
                _ => Err("usage: oa file send PATH… [--note TEXT] | oa file list TREE | oa file rm TREE ITEM… | oa file pasted TREE HANDLE [--rm NAME… | --all]".into()),
            }
        }
        Some("activity") => {
            let tree_id = a(1).ok_or("usage: oa activity TREE [--kind K]… [--archived] | oa activity TREE mark SEQ… --seen|--unseen|--archive|--unarchive")?.to_owned();
            let has = |flag: &str| args.iter().any(|x| x == flag);
            if a(2) == Some("mark") {
                let seqs = args[3..].iter().filter(|x| !x.starts_with("--")).map(|x| x.parse::<u64>().map_err(|_| format!("`{x}` isn't an item's SEQ"))).collect::<Result<Vec<_>, _>>()?;
                let either = |yes: &str, no: &str| match (has(yes), has(no)) {
                    (true, true) => Err(format!("{yes} or {no}, not both")),
                    (y, n) => Ok((y || n).then_some(y)),
                };
                let seen = either("--seen", "--unseen")?;
                let archived = either("--archive", "--unarchive")?;
                if seqs.is_empty() || (seen.is_none() && archived.is_none()) {
                    return Err("usage: oa activity TREE mark SEQ… --seen|--unseen|--archive|--unarchive".into());
                }
                return Ok(Request::ActivityMark { tree_id, seqs, seen, archived });
            }
            let kinds = args
                .iter()
                .enumerate()
                .filter(|(_, x)| *x == "--kind")
                .map(|(i, _)| match args.get(i + 1).map(String::as_str) {
                    Some("file") => Ok(ActivityKind::File),
                    Some("pin") => Ok(ActivityKind::Pin),
                    Some("wants") => Ok(ActivityKind::WantsYou),
                    Some("agent") => Ok(ActivityKind::Agent),
                    Some("job") => Ok(ActivityKind::Job),
                    Some("people") => Ok(ActivityKind::People),
                    Some(other) => Err(format!("no kind `{other}`: file, pin, wants, agent, job or people")),
                    None => Err("--kind takes a kind: file, pin, wants, agent, job or people".to_owned()),
                })
                .collect::<Result<Vec<_>, _>>()?;
            // (In an order of the app's columns: oldest first and A to Z, or --down the
            // other way; its pages by --skip, the newest-first list's by --before.)
            let by = match args.windows(2).find(|w| w[0] == "--sort").map(|w| w[1].as_str()) {
                Some("when") => Some(ActivitySortBy::When),
                Some("who") => Some(ActivitySortBy::Who),
                Some("what") => Some(ActivitySortBy::What),
                Some(other) => return Err(format!("no order `{other}`: when, who or what")),
                None if args.last().is_some_and(|x| x == "--sort") => return Err("--sort takes an order: when, who or what".into()),
                None => None,
            };
            let sort = by.map(|by| ActivitySort { by, up: !has("--down") });
            let (before_seq, skip) = (number(args, "--before")?, number::<u32>(args, "--skip")?);
            match (sort.is_some(), before_seq.is_some(), skip.is_some(), has("--down")) {
                (true, true, _, _) => return Err("--before pages the newest-first list; a sorted one's pages go by --skip N".into()),
                (false, _, true, _) => return Err("--skip pages a sorted list: give --sort when|who|what".into()),
                (false, _, _, true) => return Err("--down turns a sorted list: give --sort when|who|what".into()),
                _ => {}
            }
            Ok(Request::ActivityList {
                tree_id,
                kinds,
                archived: has("--archived"),
                before_seq,
                limit: number::<u64>(args, "--limit")?.map_or(0, |n| n.min(u64::from(u32::MAX)) as u32),
                news_after: None,
                sort,
                skip: skip.unwrap_or(0),
            })
        }
        Some("pin") => {
            // (A file's JSON, `-` for what is piped in, or the JSON itself.)
            let json = |what: &str, said: Option<String>| -> Result<Option<serde_json::Value>, String> {
                let Some(said) = said else { return Ok(None) };
                let text = if said == "-" {
                    let mut all = String::new();
                    std::io::Read::read_to_string(&mut std::io::stdin(), &mut all).map_err(|e| format!("reading the {what}: {e}"))?;
                    all
                } else if said.trim_start().starts_with(['{', '[', '"']) || said.parse::<f64>().is_ok() || matches!(said.as_str(), "null" | "true" | "false") {
                    said
                } else {
                    std::fs::read_to_string(&said).map_err(|e| format!("{said}: {e}"))?
                };
                serde_json::from_str(&text).map(Some).map_err(|e| format!("the {what} isn't JSON: {e}"))
            };
            let tree_id = || a(2).map(str::to_owned).ok_or("missing TREE");
            let name = || a(3).map(str::to_owned).ok_or("missing NAME");
            match a(1) {
                Some("updating") => {
                    let (tree_id, name) = (tree_id()?, name()?);
                    let mut percent = None;
                    let mut note = None;
                    let clear = a(4) == Some("--clear") && args.len() == 5;
                    if !clear {
                        let mut flags = args[4..].iter();
                        while let Some(flag) = flags.next() {
                            match flag.as_str() {
                                "--percent" if percent.is_none() => percent = Some(flags.next().and_then(|s| s.parse::<u8>().ok()).filter(|n| *n <= 100).ok_or("Use --percent with a number from 0 to 100.")?),
                                "--note" if note.is_none() => note = Some(flags.next().filter(|s| !s.starts_with("--")).ok_or("Give a short note after --note.")?.clone()),
                                _ => return Err("Use oa pin updating TREE NAME [--percent 0..100] [--note TEXT] or --clear alone.".into()),
                            }
                        }
                    }
                    Ok(Request::PinUpdating { tree_id, name, percent, note, clear })
                }
                Some("list") => Ok(Request::PinList { tree_id: tree_id()?.to_owned() }),
                Some("set") if args.iter().any(|x| x == "--kind") && args.iter().any(|x| x == "--view") => {
                    Err("a pin of a kind is given its data (--data), and its kind makes its view: --kind or --view, not both".into())
                }
                Some("kinds" | "kind") => Ok(Request::PinKinds),
                Some("set") => Ok(Request::PinSet {
                    tree_id: tree_id()?,
                    name: name()?,
                    title: flag_val(args, "--title"),
                    view: json("view", flag_val(args, "--view"))?,
                    data: json("data", flag_val(args, "--data"))?,
                    owner: flag_val(args, "--owner"),
                    wide: match flag_val(args, "--wide").as_deref() {
                        None if args.iter().any(|a| a == "--wide") => return Err("--wide wants on or off after it".into()),
                        None => None,
                        Some("on") => Some(true),
                        Some("off") => Some(false),
                        Some(other) => return Err(format!("--wide {other}: say on (across the whole tab) or off (in the columns)")),
                    },
                    // (Sent first, by `pin_cmd`, which names them here.)
                    pictures: None,
                    // (Its picture and what was cut, unless not wanted; `pin_cmd` asks
                    // for neither of a daemon older than them.)
                    look: !args.iter().any(|x| x == "--no-look"),
                    // (Made of its data by the daemon: `pin_cmd` sends it only to one that
                    // makes kinds.)
                    kind: flag_val(args, "--kind"),
                }),
                Some("data") => Ok(Request::PinData {
                    tree_id: tree_id()?,
                    name: name()?,
                    data: json("data", Some(a(4).ok_or("missing JSON (the data, a file of it, or - for what is piped in)")?.to_owned()))?.unwrap_or_default(),
                    merge: args.iter().any(|x| x == "--merge"),
                    look: !args.iter().any(|x| x == "--no-look"),
                }),
                Some("rm") => Ok(Request::PinRemove { tree_id: tree_id()?, name: name()? }),
                Some("look") => Ok(Request::PinLook { tree_id: tree_id()?, name: name()?, bytes: flag_val(args, "--out").is_some() }),
                Some(verb @ ("collapse" | "expand" | "unfold")) => {
                    // (Its names, or every pin of the tree: `--all`; or sections of one pin, by
                    // their ids: `--section ID`, as many as are asked.)
                    let names: Vec<String> = args.iter().skip(3).take_while(|x| !x.starts_with("--")).cloned().collect();
                    let all = args.iter().any(|x| x == "--all");
                    let ids: Vec<String> = args.windows(2).filter(|w| w[0] == "--section").map(|w| w[1].clone()).collect();
                    if args.last().is_some_and(|x| x == "--section") || (!ids.is_empty() && (names.len() != 1 || all)) {
                        return Err(format!("oa pin {verb} TREE NAME --section ID…: the sections of one pin, by their ids"));
                    }
                    if names.is_empty() == !all {
                        return Err(format!("oa pin {verb} TREE NAME… or oa pin {verb} TREE --all"));
                    }
                    let fold = match verb {
                        "collapse" => Some(true),
                        "expand" => Some(false),
                        // (As each one's view suggests: what anyone chose, let go.)
                        _ => None,
                    };
                    Ok(Request::PinFold { tree_id: tree_id()?, names, fold, ids })
                }
                Some("press") => Ok(Request::PinAction {
                    tree_id: tree_id()?,
                    name: name()?,
                    action: a(4).filter(|a| !a.starts_with("--")).ok_or("missing ACTION (what the button says it does)")?.to_owned(),
                    values: json("fields", flag_val(args, "--fields"))?.unwrap_or_default(),
                    // (Local paths by block, "" where none is named: put in the owner's folder
                    // and named by what the host answers, before it is sent.)
                    attached: crate::pin_cmd::press_attached(args)?,
                    grid: None,
                    ticked: None,
                }),
                Some("answer") => {
                    // (Your answer, which ends the press; or, with --working, what you are
                    // doing for it and how far, shown at the button till your answer.)
                    let working = flag_val(args, "--working");
                    if args.iter().any(|x| x == "--working") && working.as_deref().is_none_or(|w| w.trim().is_empty()) {
                        return Err("--working wants what you are doing for the press, in a line".into());
                    }
                    let progress = flag_val(args, "--progress");
                    if args.iter().any(|x| x == "--progress") && progress.is_none() {
                        return Err("--progress wants how far, as N/M (2/5: 2 done of 5)".into());
                    }
                    if progress.is_some() && working.is_none() {
                        return Err("--progress goes with --working: an answer ends the press".into());
                    }
                    let (done, of) = match progress.as_deref() {
                        None => (None, None),
                        Some(p) => match p.split_once('/').map(|(d, o)| (d.trim().parse::<u32>(), o.trim().parse::<u32>())) {
                            Some((Ok(done), Ok(of))) if (1..=olo_armada_proto::PIN_WORKING_MOST).contains(&of) && done <= of => (Some(done), Some(of)),
                            _ => return Err(format!("--progress {p}: say how far as N/M, N done of M steps (as 2/5), M from 1 to {}", olo_armada_proto::PIN_WORKING_MOST)),
                        },
                    };
                    // (Its words in TEXT's place, but where a flag of its own stands there: an
                    // answer may begin with "--", as "--no-verify was the cause".)
                    let (text, working) = match (a(4).filter(|t| !matches!(*t, "--working" | "--progress" | "--press")), working) {
                        (Some(_), Some(_)) => return Err("your answer, or --working with what you are doing: not both (an answer ends the press)".into()),
                        (None, None) => return Err("missing TEXT (your answer, shown on the pin at the button pressed), or --working TEXT (what you are doing for it)".into()),
                        (Some(text), None) => (text.to_owned(), false),
                        (None, Some(doing)) => (doing, true),
                    };
                    Ok(Request::PinAnswer { tree_id: tree_id()?, name: name()?, text, press: flag_val(args, "--press"), working, done, of })
                }
                Some("attention") => Ok(Request::PinAttention {
                    tree_id: tree_id()?,
                    name: name()?,
                    why: match a(4).ok_or("missing WHY (why the person should look now, in a line), or off")? {
                        "off" => None,
                        why => Some(why.to_owned()),
                    },
                }),
                _ => Err("usage: oa pin list TREE | updating TREE NAME [--percent 0..100] [--note TEXT] | --clear | set TREE NAME [--title T] [--view JSON|FILE|-] [--data JSON|FILE|-] [--owner H] [--wide on|off] [--picture KEY=PATH]… [--attention WHY|off] [--no-look] | data TREE NAME JSON|FILE|- [--merge] [--attention WHY|off] [--no-look] | look TREE NAME [--out FILE] | collapse|expand|unfold TREE NAME…|--all | attention TREE NAME WHY|off | answer TREE NAME TEXT|--working TEXT [--progress N/M] [--press ID] | press TREE NAME ACTION [--fields JSON] | rm TREE NAME | source TREE NAME [--every S [--cwd DIR] [--merge] [--always] -- COMMAND… | --pause | --resume | --run | --off]".into()),
            }
        }
        Some("board") => match a(1) {
            Some("get") => Ok(Request::BoardGet { tree_id: a(2).ok_or("missing TREE")?.into() }),
            Some("add") => Ok(Request::BoardAdd {
                tree_id: a(2).ok_or("missing TREE")?.into(),
                section: a(3).and_then(BoardSection::parse).ok_or("invalid section: doing|next|blocked_on|decisions_for_owner")?,
                text: a(4).ok_or("missing TEXT")?.into(),
                owner: flag_val(args, "--owner"),
            }),
            Some("rm") => Ok(Request::BoardRemove { tree_id: a(2).ok_or("missing TREE")?.into(), entry_id: a(3).ok_or("missing ENTRY_ID")?.into() }),
            Some("move") => Ok(Request::BoardMove {
                tree_id: a(2).ok_or("missing TREE")?.into(),
                entry_id: a(3).ok_or("missing ENTRY_ID")?.into(),
                section: a(4).and_then(BoardSection::parse).ok_or("invalid section: doing|next|blocked_on|decisions_for_owner")?,
                owner: flag_val(args, "--owner").map(Some),
            }),
            _ => Err("usage: oa board get|add|move|rm".into()),
        },
        Some("pool") => match a(1) {
            Some("status") => Ok(Request::PoolStatus),
            Some("enable") => Ok(Request::PoolAccountSetEnabled { account_id: a(2).ok_or("missing ID")?.into(), enabled: true }),
            Some("disable") => Ok(Request::PoolAccountSetEnabled { account_id: a(2).ok_or("missing ID")?.into(), enabled: false }),
            Some("rm") => Ok(Request::PoolAccountRemove { account_id: a(2).ok_or("missing ID")?.into() }),
            _ => Err("usage: oa pool status|enable ID|disable ID|rm ID (accounts are added by signing in, from Olo Agent Armada’s Token Pool window)".into()),
        },
        Some("screen") => match a(1) {
            Some("list") => Ok(Request::ScreenList),
            Some("create" | "start") => {
                let name = a(2).ok_or("missing NAME")?.to_owned();
                // (Its own flags before `--`; after it, the command's words are its own, a
                // `--width` of its too.)
                let (head, cmd) = match args.iter().position(|x| x == "--") {
                    Some(p) => (&args[..p], Some(args[p + 1..].to_vec())),
                    None => (args, None),
                };
                Ok(Request::ScreenCreate {
                    name,
                    width: number(head, "--width")?.unwrap_or(1280),
                    height: number(head, "--height")?.unwrap_or(800),
                    assign_agent: flag_val(head, "--assign"),
                    initial_command: cmd,
                })
            }
            Some("stop") => Ok(Request::ScreenStop { screen_id: a(2).ok_or("missing screen name or ID")?.into() }),
            Some("assign") => Ok(Request::ScreenAssign { screen_id: a(2).ok_or("missing SCREEN_ID")?.into(), agent_handle: a(3).map(str::to_owned) }),
            Some("paste-secret") => Ok(Request::ScreenGuardedPasteSecret {
                tree_id: a(2).ok_or("missing TREE")?.into(),
                handle: a(3).ok_or("missing HANDLE")?.into(),
                screen_id: a(4).ok_or("missing SCREEN_ID")?.into(),
                op_ref: a(5).ok_or("missing op:// REF")?.into(),
                find: FillFind::parse(&args[6..]).map_err(|why| why.words().to_owned())?,
            }),
            Some("vault") => Ok(Request::ScreenVaultList { screen_id: a(2).ok_or("missing SCREEN_ID")?.into() }),
            Some("fill") => {
                let field = a(4).filter(|arg| !arg.starts_with("--"));
                Ok(Request::ScreenGuardedVaultFill {
                    screen_id: a(2).ok_or("missing SCREEN_ID")?.into(),
                    item_id: a(3).ok_or("missing ITEM_ID")?.into(),
                    field: field.unwrap_or("password").into(),
                    destination: ScreenFillDestination::Find(FillFind::parse(&args[4 + usize::from(field.is_some())..]).map_err(|why| why.words().to_owned())?),
                })
            }
            _ => Err("usage: oa screen list|start|stop|assign|paste-secret|vault|fill (a screen is driven with olo-screen: olo-screen --help)".into()),
        },
        Some("vault") => match a(1) {
            Some("list") => {
                if args.iter().any(|x| x == "--agent" || x.starts_with("--agent=")) {
                    return Err("`--agent` is gone. Use `oa vault list TREE` to see the items available to you.".into());
                }
                Ok(Request::VaultList { tree_id: a(2).ok_or("missing TREE")?.into(), agent_handle: None, from_shell: true })
            }
            Some("import") => {
                let tree_id = a(2).ok_or("missing TREE")?.to_owned();
                let op_ref = a(3).ok_or("missing op://VAULT/ITEM")?.to_owned();
                let imported = olo_armada_proto::op_cli::fetch_item(&op_ref, None).map_err(|e| format!("import from `op`: {e}"))?;
                Ok(olo_armada_proto::VaultPrivateImport {
                    tree_id,
                    title: imported.title,
                    category: imported.category,
                    url: imported.url,
                    username: imported.username,
                    source_op_ref: Some(imported.source_op_ref),
                    fields: imported.fields,
                }.request(!args.iter().any(|arg| arg == "--private")))
            }
            Some("add") => {
                let tree_id = a(2).ok_or("missing TREE")?.to_owned();
                let title = a(3).ok_or("missing TITLE")?.to_owned();
                let username = flag_val(args, "--username");
                let password = if args.iter().any(|x| x == "--password-stdin") {
                    use std::io::Read;
                    let mut buf = String::new();
                    std::io::stdin().read_to_string(&mut buf).map_err(|e| format!("read password from stdin: {e}"))?;
                    let trimmed = buf.trim_end_matches(['\r', '\n']).to_owned();
                    (!trimmed.is_empty()).then_some(trimmed)
                } else {
                    flag_val(args, "--password")
                };
                let url = flag_val(args, "--url");
                let notes = flag_val(args, "--notes");
                let category = flag_val(args, "--category").unwrap_or_else(|| "LOGIN".into());
                let mut fields = Vec::new();
                if let Some(ref u) = username {
                    fields.push(VaultFieldPayload { key: "username".into(), label: "Username".into(), value: u.clone(), secret: false });
                }
                if let Some(ref p) = password {
                    fields.push(VaultFieldPayload { key: "password".into(), label: "Password".into(), value: p.clone(), secret: true });
                }
                if let Some(ref n) = notes {
                    fields.push(VaultFieldPayload { key: "notes".into(), label: "Notes".into(), value: n.clone(), secret: true });
                }
                Ok(Request::VaultImport { tree_id, title, category, url, username, source_op_ref: None, fields, share: VaultShare::On })
            }
            Some("rm") => Ok(Request::VaultRemove { tree_id: a(2).ok_or("missing TREE")?.into(), item_id: a(3).ok_or("missing ITEM_ID")?.into() }),
            Some("public") => {
                let [_, _, tree_id, item_id] = args else { return Err("Usage: oa vault public TREE ITEM".into()) };
                Ok(Request::VaultPublicKey { tree_id: tree_id.clone(), item_id: item_id.clone() })
            }
            Some("grant-signing" | "revoke-signing") => {
                let (words, item_id) = match args {
                    [words @ .., flag, item] if flag == "--item" && !item.is_empty() => (words, Some(item.clone())),
                    _ => (args, None),
                };
                if words.iter().any(|word| word == "--item") {
                    return Err("Put --item ITEM after the other arguments.".into());
                }
                let (tree_id, grant) = match words {
                    [_, action, tree, handle, repo, tag] if action == "grant-signing" => (tree, Some(olo_armada_proto::SigningGrant { handle: handle.clone(), repo: repo.clone(), tag: tag.clone() })),
                    [_, action, tree] if action == "revoke-signing" => (tree, None),
                    _ => return Err("Usage: oa vault grant-signing TREE AGENT REPO TAG [--item ITEM] or oa vault revoke-signing TREE [--item ITEM]".into()),
                };
                Ok(Request::VaultSigningGrant { tree_id: tree_id.clone(), item_id, grant })
            }
            Some("check-signing" | "sign") => {
                use base64::{Engine as _, engine::general_purpose::STANDARD};
                use std::io::Read;
                let [_, action, tree_id, item_id, role, repo, tag, fingerprint] = args else {
                    return Err("Usage: oa vault sign|check-signing TREE ITEM ROLE REPO TAG FINGERPRINT".into());
                };
                let role = release_role(role)?;
                let input = if action == "sign" {
                    let crx = role == olo_armada_proto::VaultReleaseRole::Crx;
                    let limit = if crx { 32 } else { olo_armada_proto::release_manifest::MAX_MANIFEST };
                    let mut input = Vec::new();
                    std::io::stdin().take(limit as u64 + 1).read_to_end(&mut input).map_err(|e| format!("read signing input: {e}"))?;
                    if crx && input.len() != 32 {
                        return Err("Give the 32 bytes of the CRX SHA-256 digest.".into());
                    }
                    if input.len() > limit {
                        return Err("The release manifest exceeds 1 MiB.".into());
                    }
                    Some(STANDARD.encode(input))
                } else {
                    None
                };
                let signing = olo_armada_proto::ReleaseSigning { role, repo: repo.clone(), tag: tag.clone(), fingerprint: fingerprint.clone(), input };
                Ok(Request::VaultSign { tree_id: tree_id.clone(), item_id: item_id.clone(), signing })
            }
            Some("allow-ssh") => {
                let [_, _, fingerprint] = args else { return Err("Usage: oa vault allow-ssh SHA256:…".into()) };
                Ok(Request::VaultAllowSsh { fingerprint: fingerprint.clone() })
            }
            Some("reserve") => {
                let usage = "Usage: oa vault reserve TREE ITEM crx|ed25519|ml-dsa-87";
                let [_, _, tree_id, item_id, role] = args else { return Err(usage.into()) };
                let role = release_role(role)?;
                Ok(Request::VaultReserve { tree_id: tree_id.clone(), item_id: item_id.clone(), role })
            }
            Some("share") => parse_vault_share(args, olo_armada_proto::now_ms()),
            Some("grant" | "revoke") => Err("Use `oa vault share TREE ITEM` to share with the whole project's agents.".into()),
            Some("get") => Ok(Request::VaultRead {
                tree_id: a(2).ok_or("missing TREE")?.into(),
                item_id: a(3).ok_or("missing ITEM_ID")?.into(),
                field: flag_val(args, "--field"),
                screen_id: flag_val(args, "--screen"),
                screen_token: std::env::var("OLO_ARMADA_SCREEN_TOKEN").ok().filter(|s| !s.is_empty()),
            }),
            _ => Err("usage: oa vault list|add|import|reserve|allow-ssh|public|grant-signing|revoke-signing|check-signing|sign|share|get|rm".into()),
        },
        Some("agy") => match a(1) {
            Some("status") => Ok(Request::AgyAuthStatus),
            Some("login") => match a(2) {
                Some("start") | None => Ok(Request::AgyLoginStart),
                Some("poll") => Ok(Request::AgyLoginPoll { login_id: a(3).ok_or("missing LOGIN_ID")?.into() }),
                Some("code") => Ok(Request::AgyLoginSubmitCode { login_id: a(3).ok_or("missing LOGIN_ID")?.into(), code: a(4).ok_or("missing CODE")?.into() }),
                Some("cancel") => Ok(Request::AgyLoginCancel { login_id: a(3).ok_or("missing LOGIN_ID")?.into() }),
                _ => Err("usage: oa agy login [start|poll ID|code ID CODE|cancel ID]".into()),
            },
            _ => Err("usage: oa agy status|login".into()),
        },
        Some("provider") => match a(1) {
            Some("list") => Ok(Request::ProviderList),
            Some("pool") => {
                let cli = a(2).and_then(CliKind::parse).ok_or("missing provider (claude|codex|pi)")?;
                let enabled = a(3).and_then(parse_on_off).ok_or("expected on|off")?;
                Ok(Request::ProviderSetPoolEnabled { cli, enabled })
            }
            Some("login") => {
                let cli = a(2).and_then(CliKind::parse).ok_or("missing provider (claude|codex|agy)")?;
                Ok(Request::ProviderLoginStart { cli })
            }
            Some("skills") => {
                let cli = a(2).and_then(CliKind::parse).filter(|c| *c != CliKind::Command).ok_or("missing harness (claude|codex|agy|pi)")?;
                Ok(Request::ProviderSkillsInstall { cli })
            }
            _ => Err("usage: oa provider list|pool <CLI> on|off|login <CLI>|skills <CLI>".into()),
        },
        _ => Err(format!("unknown command `{}` (run `oa --help`)", args[0])),
    }
}

/// How long ago `at_ms` was, as a reminder's line says it.
/// What one app of a person's has in front of it, as `oa who` says it.
fn showing_said(s: &olo_armada_proto::presence::Showing) -> String {
    use olo_armada_proto::presence::{PlaceTab, TypingInto};
    match (s.tab, s.agent.as_deref(), s.typing) {
        (_, Some(agent), Some(TypingInto::Bar)) => format!("typing in {agent}'s message bar"),
        (_, Some(agent), Some(TypingInto::Terminal)) => format!("typing in {agent}'s terminal"),
        (_, Some(agent), None) => format!("{agent}'s terminal in front of them"),
        (Some(PlaceTab::Activity), ..) => "the Activity tab".into(),
        (Some(PlaceTab::Board), ..) => "the Status tab".into(),
        (Some(PlaceTab::Pins), ..) => "the Agent Pins".into(),
        (Some(PlaceTab::Vault), ..) => "the Vault".into(),
        (Some(PlaceTab::TokenPool), ..) => "the Token Pool".into(),
        (Some(PlaceTab::Screens), ..) => "the Agent Screens".into(),
        _ => "this tree".into(),
    }
}

pub(crate) fn ago(at_ms: i64) -> String {
    match now_ms().saturating_sub(at_ms).max(0) / 1000 {
        s if s < 60 => "just now".to_owned(),
        s if s < 3600 => format!("{} min ago", s / 60),
        s if s < 86_400 => format!("{} h ago", s / 3600),
        s => format!("{} d ago", s / 86_400),
    }
}

pub(crate) fn flag_val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

/// `flag`'s whole number, or none where it isn't given: refused where it is given and is
/// no whole number of `T` (a word, a negative, one too large), or given more than once. (A
/// cursor or a count read with `.parse().ok()` took a word for none, so `--since x` was
/// answered from the tree's first event, 2026-12-08.)
pub(crate) fn number<T: std::str::FromStr>(args: &[String], flag: &str) -> Result<Option<T>, String> {
    let given: Vec<&str> = args.windows(2).filter(|w| w[0] == flag).map(|w| w[1].as_str()).collect();
    if args.last().is_some_and(|last| last == flag) {
        return Err(format!("{flag} takes a whole number, and none is given"));
    }
    whole(flag, &given)
}

/// What `named` was given, as a whole number of `T`, in the words [`number`] says.
fn whole<T: std::str::FromStr>(named: &str, given: &[&str]) -> Result<Option<T>, String> {
    match given {
        [] => Ok(None),
        [one] => one.parse().map(Some).map_err(|_| format!("{named} takes a whole number, not `{one}`")),
        many => Err(format!("{named} takes a whole number, given once, not {}", many.iter().map(|g| format!("`{g}`")).collect::<Vec<_>>().join(" and "))),
    }
}

/// Every value of `flag`, given once or more (`--handle a --handle b`), each also split at
/// commas (`--handle a,b`).
fn flag_vals(args: &[String], flag: &str) -> Vec<String> {
    args.windows(2).filter(|w| w[0] == flag).flat_map(|w| w[1].split(',').map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned).collect::<Vec<_>>()).collect()
}

/// The words of `--file PATH`: the file's, or what is on stdin for `-`.
fn words_of_file(path: &str) -> Result<String, String> {
    if path == "-" {
        let mut words = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut words).map_err(|e| format!("read stdin: {e}"))?;
        return Ok(words);
    }
    std::fs::read_to_string(path).map_err(|e| format!("read {path}: {e}"))
}

/// The options in `words`, every one read: each of `valued` once, its value after it or
/// after `=` (`--ttl=30m`), and each of `bare`; any other word, an option given twice, or one
/// with no value (the last word, or another option after it) is an error. (Read as not
/// given, a vault share's `--ttl` at the end, when there were shares, made one till revoked.)
pub(crate) fn options_of(words: &[String], valued: &[&str], bare: &[&str]) -> Result<std::collections::BTreeMap<String, String>, String> {
    options_given(words, valued, &[], bare).map(|given| given.once)
}

/// The options of a command, as [`options_given`] reads them.
#[derive(Default)]
struct Given {
    /// Each option taken once (`valued` and `bare`): its value, a bare one's "".
    once: std::collections::BTreeMap<String, String>,
    /// Each of `repeated`'s: its values, as often and in the order given.
    many: std::collections::BTreeMap<String, Vec<String>>,
}

/// The options in `words`: `valued` and `bare` at most once, `repeated` kept each time given
/// (a value as the next word, or after `=`). One the command doesn't take is refused by
/// name, as is one given twice or with no value.
fn options_given(words: &[String], valued: &[&str], repeated: &[&str], bare: &[&str]) -> Result<Given, String> {
    let mut given = Given::default();
    let mut words = words.iter();
    while let Some(word) = words.next() {
        let (name, value) = match word.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value.to_owned())),
            _ => (word.as_str(), None),
        };
        let value = if bare.contains(&name) && value.is_none() {
            String::new()
        } else if valued.contains(&name) || repeated.contains(&name) {
            match value {
                Some(value) => value,
                None => match words.next() {
                    Some(value) if !value.starts_with("--") => value.clone(),
                    _ => return Err(format!("{name} needs a value")),
                },
            }
        } else {
            let all: Vec<&str> = valued.iter().chain(repeated).chain(bare).copied().collect();
            return Err(format!("`{word}` isn’t one of this command’s options ({})", all.join(", ")));
        };
        if repeated.contains(&name) {
            given.many.entry(name.to_owned()).or_default().push(value);
        } else if given.once.insert(name.to_owned(), value).is_some() {
            return Err(format!("{name} is given twice"));
        }
    }
    Ok(given)
}

/// `words` up to `--`, and what follows it (a harness's own flags), where it is given.
fn before_flags(words: &[String]) -> (&[String], Option<&[String]>) {
    match words.iter().position(|w| w == "--") {
        Some(at) => (&words[..at], Some(&words[at + 1..])),
        None => (words, None),
    }
}

/// `--env KEY=VALUE`s as an entry's environment: a KEY an entry may not set refused by name
/// ([`olo_armada_core::harness::env_name_refused`]), as is one given twice. A value is never
/// said back, in a refusal either.
fn env_given(pairs: &[String]) -> Result<std::collections::BTreeMap<String, String>, String> {
    let mut env = std::collections::BTreeMap::new();
    for pair in pairs {
        let (name, value) = pair.split_once('=').ok_or_else(|| format!("--env takes KEY=VALUE: `{pair}` has no `=`"))?;
        if let Some(why) = olo_armada_core::harness::env_name_refused(name) {
            return Err(why);
        }
        if env.insert(name.to_owned(), value.to_owned()).is_some() {
            return Err(format!("--env {name} is given twice"));
        }
    }
    Ok(env)
}

fn parse_effort(value: &str) -> Result<Effort, String> {
    Effort::parse(value).ok_or_else(|| format!("Unknown effort `{value}`. Choose low, medium, high, xhigh, persistent, max or ultra."))
}

/// `oa agent add TREE HANDLE [OPTION…] [-- FLAG…]` (`args` from TREE on): an agent's whole
/// entry. Each `--tag`, `--env` and `--deny-tool` is kept (a second `--tag` was dropped
/// without a word), an option it doesn't take is refused by name, and what follows `--` is
/// its harness's own flags (read as options before: `-- --model x` set its model).
fn agent_add(args: &[String]) -> Result<Request, String> {
    const USAGE: &str = "usage: oa agent add TREE HANDLE --cli CLI --cwd DIR [OPTION…] [-- FLAG…] (oa --help lists them)";
    let (words, flags) = before_flags(args);
    let [tree_id, handle, options @ ..] = words else { return Err(USAGE.into()) };
    if tree_id.starts_with("--") || handle.starts_with("--") {
        return Err(USAGE.into());
    }
    let given = options_given(
        options,
        &["--cli", "--cwd", "--model", "--effort", "--parent", "--role", "--kind", "--account", "--token-pool"],
        &["--tag", "--env", "--deny-tool"],
        &["--full-permissions", "--auto-approve", "--keep-going", "--start"],
    )?;
    let once = |name: &str| given.once.get(name).cloned();
    let many = |name: &str| given.many.get(name).cloned().unwrap_or_default();
    let cli = match once("--cli") {
        Some(cli) => CliKind::parse(&cli).ok_or_else(|| format!("--cli takes claude, codex, agy, pi or command, not `{cli}`"))?,
        None => CliKind::Claude,
    };
    let mut m = AgentManifest::minimal(tree_id, handle, cli, once("--cwd").unwrap_or_else(|| ".".into()));
    m.model = once("--model");
    m.effort = once("--effort").as_deref().map(parse_effort).transpose()?;
    m.parent_handle = once("--parent");
    m.role = once("--role");
    m.kind = once("--kind");
    m.provider_account = once("--account");
    m.tags = many("--tag");
    m.env = env_given(&many("--env"))?;
    m.policy.deny_tools = many("--deny-tool");
    if let Some(on) = once("--token-pool") {
        m.policy.allow_token_pool = parse_on_off(&on).ok_or("--token-pool takes on or off")?;
    }
    m.policy.full_permissions = given.once.contains_key("--full-permissions");
    m.policy.auto_approve = given.once.contains_key("--auto-approve");
    m.policy.keep_going = given.once.contains_key("--keep-going");
    m.policy.explicit_flags = flags.is_some();
    m.flags = flags.map(<[String]>::to_vec).unwrap_or_default();
    Ok(Request::AgentUpsert { manifest: m, start_now: given.once.contains_key("--start") })
}

/// `oa agent set TREE HANDLE [OPTION…] [-- FLAG…]` (`args` from TREE on): what an agent's
/// entry holds for its next start, changed; `--` replaces its flags with those after it
/// (none: no flags).
fn agent_set(args: &[String]) -> Result<Request, String> {
    const USAGE: &str = "usage: oa agent set TREE HANDLE [--env KEY=VALUE]… [--unset-env KEY]… [--deny-tool NAME]… [--allow-tool NAME]… [--tag T]… [--untag T]… [-- FLAG…]";
    let (words, flags) = before_flags(args);
    let [tree_id, handle, options @ ..] = words else { return Err(USAGE.into()) };
    if tree_id.starts_with("--") || handle.starts_with("--") {
        return Err(USAGE.into());
    }
    if let Some(flag) = options.iter().find(|arg| matches!(arg.as_str(), "--effort" | "--model")) {
        let value = if flag == "--effort" { "LEVEL" } else { "ID" };
        return Err(format!("Use `oa assist {tree_id} {handle} {flag} {value}` for the next start. Give default to clear it."));
    }
    let given = options_given(options, &[], &["--env", "--unset-env", "--deny-tool", "--allow-tool", "--tag", "--untag"], &[])?;
    if given.many.is_empty() && flags.is_none() {
        return Err(format!("nothing to change: {USAGE}"));
    }
    let many = |name: &str| given.many.get(name).cloned().unwrap_or_default();
    Ok(Request::AgentSetEntry {
        tree_id: tree_id.clone(),
        handle: handle.clone(),
        env: env_given(&many("--env"))?,
        env_unset: many("--unset-env"),
        deny_tools: many("--deny-tool"),
        allow_tools: many("--allow-tool"),
        tags: many("--tag"),
        untag: many("--untag"),
        flags: flags.map(<[String]>::to_vec),
    })
}

/// What is removed from the temporary folder `folder` by age, as `days` (a person's choice,
/// [`olo_armada_proto::wire::DaemonStatus::temp_clean_days`]) says.
fn temp_cleaning(folder: &str, days: Option<u32>) -> String {
    use olo_armada_core::temp::{DEFAULT_DAYS, RUNS_DAYS};
    let runs = format!("files unused for {RUNS_DAYS} days are removed from an agent's folder");
    match days {
        Some(d) if d > 0 => format!("{runs}, and from the rest of {folder} files unused for {d} day{}", if d == 1 { "" } else { "s" }),
        Some(_) => format!("{runs}; the rest of {folder} is kept, as a person chose (`oa temp clean --days {DEFAULT_DAYS}` removes files unused for {DEFAULT_DAYS} days)"),
        None => format!("{runs}; the rest of {folder} is kept until a person chooses: `oa temp clean --days {DEFAULT_DAYS}` removes files unused for {DEFAULT_DAYS} days from now on"),
    }
}

/// `bytes` as a person reads a size.
fn shown_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["bytes", "KB", "MB", "GB", "TB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1000.0 && unit < UNITS.len() - 1 {
        size /= 1000.0;
        unit += 1;
    }
    if unit == 0 { format!("{bytes} bytes") } else { format!("{size:.1} {}", UNITS[unit]) }
}

fn release_role(name: &str) -> Result<olo_armada_proto::VaultReleaseRole, String> {
    use olo_armada_proto::VaultReleaseRole;
    match name {
        "crx" => Ok(VaultReleaseRole::Crx),
        "ed25519" => Ok(VaultReleaseRole::Ed25519),
        "ml-dsa-87" => Ok(VaultReleaseRole::MlDsa87),
        _ => Err("Choose crx, ed25519 or ml-dsa-87.".into()),
    }
}

fn print_human(data: &ResponseData, prefer_toml: bool, show_full: bool, sorted_past: Option<u32>) {
    match data {
        ResponseData::Ok => println!("ok"),
        ResponseData::McpServers(value) => println!("{}", serde_json::to_string_pretty(value).unwrap_or_default()),
        ResponseData::ManagedSkills(value) => println!("{}", serde_json::to_string_pretty(value).unwrap_or_default()),
        ResponseData::McpSignIn(flow) => println!("Open this URL to sign in. Pass the callback URL to oa mcp finish on standard input.\n{}", flow.url),
        ResponseData::DaemonStatus(st) => {
            let hb_age_ms = if st.monitor_heartbeat_ms > 0 { now_ms().saturating_sub(st.monitor_heartbeat_ms) } else { -1 };
            // (Asleep with no agent alive to watch: its heartbeat is as old as that, and
            // said so, not as a number that reads like a watch that stopped.)
            let monitor = if st.monitor_at_rest { "monitor at rest".to_owned() } else { format!("monitor_hb={hb_age_ms}ms ago") };
            let rel_label = match (&st.is_release, &st.release_tag) {
                (true, Some(tag)) => format!(" release {tag}"),
                (false, _) => " (dev build)".to_owned(),
                _ => String::new(),
            };
            println!("olo-armadad {}{rel_label} (pid {}, user {}, uptime {}s, {monitor})", st.version, st.pid, st.user, st.uptime_secs);
            for hold in &st.account_holds {
                println!("  {}", hold.line());
            }
            println!("  trees: {}, live agents: {}, connected users: {}", st.trees, st.live_agents, st.connected_users);
            use olo_armada_proto::TokenPool;
            match &st.token_pool {
                Some(TokenPool::Connected { hosted, proxy_port, on, claude, codex }) => {
                    let source = if *hosted { "host service" } else { "desktop" };
                    let switch = |on: bool| if on { "on" } else { "off" };
                    let proxy = if *proxy_port == 0 { String::new() } else { format!(", proxy 127.0.0.1:{proxy_port}") };
                    println!("  token pool: {source} {}{proxy}, Claude {}, Codex {}", switch(*on), switch(*claude), switch(*codex));
                }
                Some(TokenPool::Isolated) => println!("  token pool: isolated daemon, no pool configured"),
                Some(TokenPool::Unavailable) => println!("  token pool: no usable reply"),
                None => println!("  token pool: this daemon did not report its switches"),
            }
            if let Some(hp) = &st.host_pieces {
                let sc = if hp.screens.installed {
                    hp.screens.release.as_deref().unwrap_or("installed")
                } else {
                    "not installed"
                };
                let pool = if hp.pool.installed {
                    hp.pool.release.as_deref().unwrap_or("installed")
                } else {
                    "not installed"
                };
                println!("  agent screens: {sc}, olo-pool-host: {pool}");
                for p in &hp.pending_updates {
                    let span = match (&p.from, &p.to) {
                        (Some(f), Some(t)) if f != t => format!(" {f} → {t}"),
                        (None, Some(t)) => format!(" → {t}"),
                        _ => String::new(),
                    };
                    println!("  pending update: {}{span} ({})", p.name, p.reason);
                }
            }
            if let Some(waits) = st.waits_held {
                println!("  waits held: {waits} (oa wait)");
            }
            if let Some(until) = st.upgrade_hold_until
                && until > now_ms()
            {
                println!("  upgrade hold active until {} ({})", until, st.upgrade_hold_reason.as_deref().unwrap_or("unspecified"));
            }
            for said in st.sockets_said() {
                println!("  {said}");
            }
            if !st.path_limits_unkept.is_empty() {
                println!(
                    "  folders to keep from or to (path_acl), no longer kept: Olo Agent Armada doesn't sandbox agents. Named by {}. Take them out of all of these with `oa path-limits remove`",
                    st.path_limits_unkept.join(", ")
                );
            }
            if !st.old_ssh_folders.is_empty() {
                let n = st.old_ssh_folders.len();
                println!(
                    "  {n} agent{} had an ~/.ssh of {} own from an older build, kept as it was and no longer used (removed with its agent by `oa prune`):",
                    if n == 1 { "" } else { "s" },
                    if n == 1 { "its" } else { "their" }
                );
                for old in &st.old_ssh_folders {
                    let keys = if old.private_keys.is_empty() { String::new() } else { format!(" (private keys: {}; move any you want to keep)", old.private_keys.join(", ")) };
                    println!("    {}: {}{keys}", old.agent.as_deref().unwrap_or("an agent already pruned"), old.folder);
                }
                println!(
                    "  {} known_hosts {} no longer read, and nothing in {} was copied: ssh and `git push` may stop at a host's key the account's ~/.ssh/known_hosts hasn't seen",
                    if n == 1 { "Its" } else { "Their" },
                    if n == 1 { "is" } else { "are" },
                    if n == 1 { "it" } else { "them" }
                );
            }
            if !st.old_sandboxes.is_empty() {
                let n = st.old_sandboxes.len();
                println!(
                    "  {n} agent{} still in the sandbox an older build started {} in, till {} started again: {}",
                    if n == 1 { "" } else { "s" },
                    if n == 1 { "it" } else { "them" },
                    if n == 1 { "it is" } else { "each is" },
                    st.old_sandboxes.join(", ")
                );
            }
            if !st.account_secrets.is_empty() {
                println!("  every agent can use these of the account's, as the account does (there is no sandbox): {}", st.account_secrets.join(", "));
            }
            // (Whether its agents can run containers, and how: an agent reads it here.)
            if let Some(c) = &st.containers {
                if c.on {
                    println!("  containers: the account's podman service, at {}: each agent's run, job and terminal is given it as CONTAINER_HOST (except an agent under a sandbox a person set), so its podman is that service's client; a container started outlives its agent's stop", c.host);
                } else {
                    println!("  containers: none for agents here: the account's podman service isn't on (Set Up's \u{201c}Let agents here run containers\u{201d} in Olo Agent Armada turns it on)");
                }
            }
            if let Some(folder) = &st.temp_dir {
                println!("  temporary files: {folder}, the TMPDIR of every program the daemon starts (each agent's a folder of its own in it, {folder}/olo-armada/…)");
                if let Some(why) = &st.temp_refused {
                    println!("    not ~/tmp: {why}");
                }
                if let Some(why) = &st.temp_agents_refused {
                    println!("    {why}");
                }
                println!("    {}", temp_cleaning(folder, st.temp_clean_days));
            }
        }
        ResponseData::Temp(t) => {
            let at_least = if t.at_least { "at least " } else { "" };
            println!("temporary files: {}, {at_least}{} in {} file{}", t.folder, shown_bytes(t.bytes), t.files, if t.files == 1 { "" } else { "s" });
            if let Some(why) = &t.refused {
                println!("  not ~/tmp: {why}");
            }
            if let Some(why) = &t.agents_refused {
                println!("  {why}");
            }
            println!("  {}", temp_cleaning(&t.folder, t.clean_days));
            if let Some(r) = &t.removed {
                let ago = now_ms().saturating_sub(r.at_ms) / 60_000;
                let when = if ago < 1 { "just now".to_owned() } else { format!("{ago} min ago") };
                let cut = if r.cut_short { " (stopped at its time limit: the rest at the next)" } else { "" };
                println!("  last cleaned {when}: {} file{} ({}) and {} empty folder{} removed{cut}", r.files, if r.files == 1 { "" } else { "s" }, shown_bytes(r.bytes), r.folders, if r.folders == 1 { "" } else { "s" });
            }
        }
        ResponseData::PathLimitsRemoved { named } if named.is_empty() => println!("no manifest or kind names folders to keep from or to"),
        ResponseData::PathLimitsRemoved { named } => println!("folders to keep from or to (path_acl) taken out of {}", named.join(", ")),
        ResponseData::PeopleHere(people) => {
            if people.is_empty() {
                println!("nobody is connected");
            }
            for p in people {
                let name = if p.display_name.is_empty() || p.display_name == p.handle { p.handle.clone() } else { format!("{} ({})", p.display_name, p.handle) };
                let shows: Vec<String> = p.showing.iter().map(showing_said).collect();
                let shows = if shows.is_empty() { "connected, nothing of this tree in front of them".to_owned() } else { shows.join("; ") };
                println!("{name}: {shows}");
                // (A person's to read: how the host knows them, since when, and how they came.)
                let mut how = Vec::new();
                if let Some(level) = &p.known_by {
                    how.push(match level {
                        olo_armada_proto::AuthLevel::VerifiedKey { .. } => "known by their own SSH key",
                        olo_armada_proto::AuthLevel::ClaimedHandle { .. } => "by a shared SSH key (the name is their own word)",
                        olo_armada_proto::AuthLevel::LocalPeer { .. } => "by this computer's account (the name is their own word)",
                    }
                    .to_owned());
                }
                if let Some(at) = p.connected_at {
                    how.push(format!("connected {}", ago(at)));
                }
                if !p.ways_in.is_empty() {
                    let ways: Vec<&str> = p
                        .ways_in
                        .iter()
                        .map(|w| match w {
                            olo_armada_proto::presence::PresenceVia::Local => "on this computer",
                            olo_armada_proto::presence::PresenceVia::Ssh => "through SSH",
                            olo_armada_proto::presence::PresenceVia::Quic => "through QUIC",
                            olo_armada_proto::presence::PresenceVia::Other => "another way",
                        })
                        .collect();
                    how.push(ways.join(" and "));
                }
                if !how.is_empty() {
                    println!("  {}", how.join(", "));
                }
            }
        }
        ResponseData::WhoAmI { agent, is_fork, read_only } => match agent {
            Some(a) => {
                println!("{}/{} ({}, state={}{}{})", a.tree_id, a.handle, a.cli.as_str(), a.state.short_label(), if *is_fork { ", FORK" } else { "" }, if *read_only { ", READ-ONLY" } else { "" })
            }
            None => println!("not bound to a managed agent session"),
        },
        ResponseData::Trees(trees) => {
            for t in trees {
                println!("{:<18} {:<22} live={}/{} attention={} pins_wanting={} root={}", t.tree_id, t.name, t.live_agents, t.total_agents, t.attention_count, t.pins_wanting, t.root_cwd);
            }
        }
        ResponseData::TreeManifest(m) => {
            if prefer_toml {
                println!("{}", toml::to_string_pretty(m).unwrap_or_default());
            } else {
                println!("{}", serde_json::to_string_pretty(m).unwrap_or_default());
            }
        }
        ResponseData::Agents(list) => {
            for a in list {
                let mut badges = String::new();
                if a.lineage.is_fork {
                    badges.push_str(" [FORK RO]");
                }
                if let Some(elevation) = &a.elevation {
                    badges.push_str(&format!(" [ELEVATED until {} UTC]", elevation_end(elevation.until_epoch_secs)));
                }
                if a.full_permissions {
                    badges.push_str(" [FULL]");
                }
                if a.auto_approve {
                    match a.auto_approve_after_secs {
                        Some(secs) => badges.push_str(&format!(" [AUTO {secs}s]")),
                        None => badges.push_str(" [AUTO]"),
                    }
                }
                if a.keep_going {
                    match (a.keep_going_rested, a.keep_going_after_minutes, a.keep_going_in_a_row) {
                        (Some(said), _, _) => badges.push_str(&format!(" [KEEP RESTED {said}]")),
                        (None, Some(after), Some(row)) => badges.push_str(&format!(" [KEEP {after}m×{row}]")),
                        _ => badges.push_str(" [KEEP]"),
                    }
                }
                // (The account's own MCP servers and connectors: switched on for it, or run by
                // its harness whatever the switch says.)
                if a.account_mcp_always {
                    badges.push_str(" [ACCOUNT MCP: ALWAYS]");
                } else if a.account_mcp {
                    badges.push_str(" [ACCOUNT MCP]");
                }
                let eff = a.shown_effort().map(|e| e.as_str()).unwrap_or("-");
                let rss_mb = a.resources.rss_bytes / (1024 * 1024);
                if let Some(r) = &a.refused {
                    badges.push_str(&format!(" [REFUSED {}]", r.count));
                }
                // (Its harness said it is in another conversation, unproven: a start asks.)
                if a.lineage.unsure.is_some() {
                    badges.push_str(" [CONVERSATION UNSURE]");
                }
                if !a.waiting_on.is_empty() {
                    badges.push_str(&format!(" [WAITING FOR {}]", a.waiting_on.join(", ")));
                }
                let note = a.status_note.as_deref().unwrap_or("");
                println!(
                    "{:<18} {:<6} {:<10} eff={:<6} cpu={:4.0}% rss={:4}M ctx={:4.0}% wait={:<18}{}{}",
                    a.handle,
                    a.cli.as_str(),
                    a.state.short_label(),
                    eff,
                    a.resources.cpu_pct,
                    rss_mb,
                    a.usage.context_pct,
                    a.wait_state.display(),
                    badges,
                    if note.is_empty() { String::new() } else { format!(" — {note}") }
                );
            }
        }
        ResponseData::Agent(a) => {
            println!("{} [{}] state={}", a.handle, a.cli.as_str(), a.state.short_label());
            if a.restart_pending {
                println!("running with what it started with: its next start takes what was changed (restart_pending)");
            }
        }
        ResponseData::Conversations(list) => print_conversations(list),
        ResponseData::HarnessPreview(_) => {}
        ResponseData::Waited(waited) => crate::cli_wait::print_waited("TREE", waited),
        ResponseData::Last(h) => crate::cli_wait::print_happening("TREE", h),
        ResponseData::HostPieces(hp) => {
            if hp.pending_updates.is_empty() {
                println!("host pieces current");
            } else {
                for p in &hp.pending_updates {
                    println!("{}: {}", p.name, p.reason);
                }
            }
        }
        ResponseData::ReadOutput { text, .. } => println!("{text}"),
        ResponseData::Receipts(rs) => {
            for r in rs {
                // (By which road, or why it is kept: kept is never lost, and never to be sent
                // again.)
                let how = match (r.via, r.kept_because) {
                    (Some(via), _) => format!(": given, {}", via.said()),
                    (None, Some(why)) => format!(": kept, {}; it comes in the order sent, don't send it again", why.said()),
                    (None, None) => String::new(),
                };
                let command = if r.as_command { " given as its own command" } else { "" };
                println!("{:<18} {:?} ({}){command}{how}", r.handle, r.status, r.msg_id);
            }
        }
        ResponseData::Inbox(items) => {
            for it in items {
                println!("{} {} {}", if it.pinned { "[REMINDER]" } else { "          " }, it.id, it.body);
                if let Some(why) = it.kept_because {
                    println!("           waited: {}", why.said());
                }
                // (What was selected where a person sent it from, as the agent was told it.)
                if let Some(about) = &it.about {
                    println!("           {about}");
                }
                // (The files a person sent with it, by their names: some messages are files alone.)
                if !it.files.is_empty() {
                    let each: Vec<String> = it.files.iter().map(|f| format!("{} ({})", f.path.rsplit('/').next().unwrap_or(&f.path), olo_armada_proto::files::size_said(f.size))).collect();
                    println!("           files: {}", each.join(", "));
                }
                if it.pinned {
                    let given = it.last_given_at.map_or_else(|| "never given again".to_owned(), |at| format!("last given {}", ago(at)));
                    println!("           set by {} {} · {given}", olo_armada_proto::said_by(&it.envelope), ago(it.edited_at.unwrap_or(it.created_at)));
                }
            }
        }
        ResponseData::InboxEntry(it) => {
            let given = match (it.delivered_at, it.via) {
                (Some(at), Some(via)) => format!("given {}, {}", ago(at), via.said()),
                (Some(at), None) => format!("given {}", ago(at)),
                (None, _) => "not given yet".to_owned(),
            };
            println!("{} · from {} · kept {} · {given}", it.id, olo_armada_proto::said_by(&it.envelope), ago(it.created_at));
            if let Some(why) = it.kept_because {
                println!("waited: {}", why.said());
            }
            if let Some(about) = &it.about {
                println!("{about}");
            }
            println!();
            println!("{}", it.body);
        }
        ResponseData::Reminder { item, given } => {
            println!("reminder {} for {}: {}", item.id, item.agent_handle, item.body.lines().next().unwrap_or(""));
            if let Some(r) = given {
                println!("given: {:?}", r.status);
            }
        }
        ResponseData::Goal(receipt) => {
            let status = match receipt.status {
                olo_armada_proto::GoalStatus::Unknown => "no request in this run",
                olo_armada_proto::GoalStatus::Queued => "waiting for an empty prompt",
                olo_armada_proto::GoalStatus::Sent => "sent, result unknown",
                olo_armada_proto::GoalStatus::Confirmed => "replacement confirmed",
                olo_armada_proto::GoalStatus::NeedsConfirmation => "check the agent’s terminal for confirmation",
                olo_armada_proto::GoalStatus::Refused => "not submitted",
            };
            println!("{} goal request: {status}", receipt.cli.as_str());
            if let Some(request) = &receipt.request {
                println!("Requested: {}", request.text().unwrap_or("clear"));
            }
            println!("Active goal: {}", if receipt.active { "visible" } else { "unknown" });
        }
        ResponseData::Verb(v) => println!("supported={} applied={} — {}", v.supported, v.applied, v.message),
        ResponseData::Events { cursor, standing_boxes, waiting_for_lead, events } => {
            println!("cursor={cursor} standing_boxes={} waiting_for_lead={} events={}", standing_boxes.len(), waiting_for_lead.len(), events.len());
            for b in standing_boxes {
                println!("  [STANDING BOX] {} -> {}", b.handle, b.state.short_label());
            }
            let now = now_ms();
            for w in waiting_for_lead {
                let age_min = now.saturating_sub(w.updated_at).max(0) / 60_000;
                println!("  [WAITING FOR LEAD] {} (idle {}m)", w.handle, age_min);
            }
            for ev in events {
                println!("  #{} [{:?}] {} — {}", ev.seq, ev.kind, ev.handle.as_deref().unwrap_or("-"), ev.summary);
                if let Some(ref msg) = ev.last_message
                    && !msg.trim().is_empty()
                {
                    let display = if show_full || msg.chars().count() <= 300 { msg.clone() } else { format!("{}…", msg.chars().take(299).collect::<String>()) };
                    for line in display.lines() {
                        println!("      | {line}");
                    }
                }
            }
        }
        ResponseData::Job(j) => println!("job {} [{}] {:?} exit={}", j.job_id, j.name, j.status, j.exit_code.map_or_else(|| "-".to_owned(), |c| c.to_string())),
        ResponseData::Ports(rows) => {
            if rows.is_empty() {
                println!("No ports forwarded.");
            }
            for row in rows {
                let f = &row.forward;
                let local = row.local_ports.iter().map(|p| format!("127.0.0.1:{p}")).collect::<Vec<_>>().join(", ");
                println!("{}  {} for {} by {}  {}", f.id, f.port, f.person, f.creator, if local.is_empty() { "not open" } else { &local });
            }
        }
        ResponseData::Jobs(jobs) => {
            for j in jobs {
                println!(
                    "{} {:<18} {:<9} lock={} slot={} exit={}",
                    j.job_id,
                    j.name,
                    format!("{:?}", j.status),
                    j.lock_name.as_deref().unwrap_or("-"),
                    j.slot_name.as_deref().unwrap_or("-"),
                    j.exit_code.map_or_else(|| "-".to_owned(), |c| c.to_string())
                );
            }
        }
        ResponseData::Slots(slots) => {
            for s in slots {
                println!("{:<16} held={}/{} queued={}", s.name, s.held_by.len(), s.capacity, s.queued.len());
            }
        }
        ResponseData::Activity(page) => {
            if let Some(reading) = page.reading {
                println!(
                    "the host reads its history once after an update, to list it here: {}% read ({} of {} events); ask again in a moment",
                    reading.percent(),
                    reading.read,
                    reading.of
                );
                return;
            }
            if page.items.is_empty() {
                println!("nothing here (files sent, pins, what an agent asks of you, an agent stopped, a failed job and what people did are listed as they happen)");
            }
            for i in &page.items {
                let kind = match i.kind {
                    ActivityKind::File => "file",
                    ActivityKind::Pin => "pin",
                    ActivityKind::WantsYou => "wants",
                    ActivityKind::Agent => "agent",
                    ActivityKind::Job => "job",
                    ActivityKind::People => "people",
                    ActivityKind::Unknown => "?",
                };
                // (Who answered, where a person did; how the host knew them is in --json.)
                let now = match (i.state, i.answered_by.as_ref()) {
                    (ActivityState::Answered, Some(by)) => format!("  (answered by {})", by.name),
                    (ActivityState::Answered, None) => "  (answered)".to_owned(),
                    (ActivityState::Removed, _) => "  (removed)".to_owned(),
                    (ActivityState::RunningAgain, _) => "  (running again)".to_owned(),
                    _ => String::new(),
                };
                // (What is new is a person's: an agent has no marks.)
                let new = if !page.marked || i.seen || i.archived { ' ' } else { '•' };
                println!("{new} {:>7}  {:<11} {:<5}  {}{now}", i.seq, ago(i.at_ms), kind, i.line);
            }
            let more = match sorted_past {
                _ if !page.more => String::new(),
                Some(past) => format!(" (more: --skip {})", past as usize + page.items.len()),
                None => format!(" (older ones: --before {})", page.items.last().map_or(0, |i| i.seq)),
            };
            let unseen = if page.marked { format!(", {} not seen", page.unseen_here) } else { String::new() };
            println!("{} listed of {}{unseen}{more}", page.items.len(), page.total);
        }
        ResponseData::ActivityDetail(detail) => {
            use olo_armada_proto::activity::{DetailAnswer, DetailAnsweredBy};
            if let Some(press) = &detail.pin_press {
                println!("pressed “{}” on pin “{}”", press.action, press.title);
                for (k, v) in &press.fields {
                    println!("{k}: {v}");
                }
            }
            if let Some(stalled) = &detail.unknown_screen {
                println!("{} kept behind an unknown screen", if stalled.kept == 1 { "1 message".into() } else { format!("{} messages", stalled.kept) });
                if !stalled.first_words.is_empty() {
                    println!("first kept message: {}", stalled.first_words);
                }
                if !stalled.screen_tail.is_empty() {
                    println!("screen:\n{}", stalled.screen_tail);
                } else if stalled.screen_blank {
                    println!("screen: (blank)");
                }
            }
            if !detail.body.is_empty() {
                println!("{}", detail.body);
            }
            if let Some(cmd) = &detail.command {
                println!("command: {cmd}");
            }
            if let Some(ans) = &detail.answer {
                let said = match ans {
                    DetailAnswer::Text { text } => text.clone(),
                    DetailAnswer::Yes => "yes".into(),
                    DetailAnswer::No => "no".into(),
                    DetailAnswer::Choice { index } => format!("choice {index}"),
                    DetailAnswer::Dismissed => "dismissed".into(),
                    DetailAnswer::MovedTo { section } => format!("moved to {}", section.label()),
                    DetailAnswer::PinPressed { action } => format!("pressed “{action}”"),
                    DetailAnswer::GotIt => "got it".into(),
                    DetailAnswer::ResumedConversation { conversation } => format!("resumed {conversation}"),
                    DetailAnswer::NewConversation => "started a new conversation".into(),
                    DetailAnswer::Unknown => "answered".into(),
                };
                match &detail.answered_by {
                    Some(DetailAnsweredBy::Person { name, .. }) => println!("answer: {said} (by {name})"),
                    Some(DetailAnsweredBy::Agent { handle }) => println!("answer: {said} (by {handle})"),
                    Some(DetailAnsweredBy::AutoApprove) => println!("answer: {said} (by Auto Approve)"),
                    Some(DetailAnsweredBy::AllowRule) => println!("answer: {said} (by Allow rule)"),
                    _ => println!("answer: {said}"),
                }
            }
        }
        ResponseData::Deliveries(items) => {
            if items.is_empty() {
                println!("nothing sent (an agent sends a file to the person with: oa file send PATH --note TEXT)");
            }
            for d in items {
                let note = if d.note.is_empty() { String::new() } else { format!(" — {}", d.note.lines().next().unwrap_or_default()) };
                println!("{}  {:<28} {:>10}  from {}{note}", d.item_id, d.name, olo_armada_proto::files::size_said(d.size), d.from_handle);
            }
        }
        ResponseData::Pasted { files, retention_days } => {
            if files.is_empty() {
                println!("nothing pasted (a person pastes or drops files on an agent's terminal in Olo Agent Armada)");
            }
            let now = olo_armada_proto::now_ms();
            for p in files {
                let mins = (now - p.at_ms).max(0) / 60_000;
                let ago = match mins {
                    0 => "just now".to_owned(),
                    1..=59 => format!("{mins} min ago"),
                    60..=2879 => format!("{} h ago", mins / 60),
                    _ => format!("{} days ago", mins / 1440),
                };
                println!("{:<40} {:>10}  {ago}", p.name, olo_armada_proto::files::size_said(p.size));
            }
            if !files.is_empty() {
                match *retention_days {
                    0 => println!("Kept till a person removes them (the tree's retention_days is 0)."),
                    days => println!("Each goes once it is {days} days old (the tree's retention_days): copy what is needed longer than that."),
                }
            }
        }
        ResponseData::Pins(pins) => crate::pin_cmd::print(pins),
        ResponseData::PinLooked(looked) => println!("{}", serde_json::to_string_pretty(looked).unwrap_or_default()),
        ResponseData::Board(entries) => {
            for e in entries {
                println!("[{:<19}] {} (by {}) [{}]", e.section.label(), e.text, e.updated_by, e.id);
            }
        }
        ResponseData::PoolStatus(p) => {
            println!("Token Pool: running={} addr={} req/hr={} tokens/day={}", p.running, p.listen_addr, p.total_requests_hour, p.total_tokens_today);
            for a in &p.accounts {
                println!(
                    "  {:<12} {:<10} {:<18} enabled={} status={} quota={}",
                    a.id,
                    a.provider,
                    a.label,
                    a.enabled,
                    a.status,
                    a.quota_remaining_pct.map_or_else(|| "-".to_owned(), |q| format!("{q:.0}%"))
                );
            }
        }
        ResponseData::Screens(screens) => {
            for s in screens {
                println!("{:<14} {:<18} {}x{} running={} agent={}", s.screen_id, s.name, s.width, s.height, s.running, s.assigned_agent.as_deref().unwrap_or("-"));
            }
        }
        ResponseData::Screen(s) => println!("screen {} ({}) {}x{} running={}", s.screen_id, s.name, s.width, s.height, s.running),
        // (Where it went, once: "secret injected into filltest (the focused field of
        // filltest)" named the screen twice.)
        ResponseData::ScreenSecretPasted { screen_id, pasted_into } => {
            if pasted_into.contains(screen_id.as_str()) {
                println!("typed into {pasted_into}");
            } else {
                println!("typed into {pasted_into} of {screen_id}");
            }
        }
        ResponseData::ScreenFillReport(report) => {
            print_screen_fill(report, false);
        }
        ResponseData::ScreenFillTarget(_) => {}
        ResponseData::AgyAuthStatus(st) => {
            if st.signed_in {
                println!("Antigravity: signed in as {} (method={}, direct — outside Token Pool)", st.email.as_deref().unwrap_or("authenticated"), st.auth_method.as_deref().unwrap_or("oauth"));
            } else {
                println!("Antigravity: not signed in ({})", st.detail.as_deref().unwrap_or("run `oa agy login`"));
            }
        }
        ResponseData::Providers(list) => {
            for p in list {
                let mode = if !p.supports_pool {
                    "direct (no pool)"
                } else if p.use_token_pool {
                    "token pool"
                } else {
                    "direct"
                };
                let acct = if p.use_token_pool {
                    "-".to_owned()
                } else if p.direct_signed_in {
                    p.direct_email.clone().unwrap_or_else(|| "signed in".into())
                } else {
                    "not signed in".into()
                };
                let skills = p.skills.map(|s| format!(" skills={}", skills_said(s))).unwrap_or_default();
                println!("{:<12} {:<18} cli={} account={acct}{skills}", p.display_name, mode, if p.cli_available { "ok" } else { "missing" });
            }
        }
        ResponseData::AgyLoginSession(s) => {
            println!("provider login {} [{:?}]", s.login_id, s.state);
            if let Some(ref url) = s.auth_url {
                println!("  url: {url}");
            }
            if let Some(ref dc) = s.device_code {
                println!("  code: {dc}");
            }
            if let Some(ref email) = s.email {
                println!("  account: {email}");
            }
            if let Some(ref detail) = s.detail {
                println!("  {detail}");
            }
            if let Some(ref err) = s.error {
                println!("  error: {err}");
            }
        }
        ResponseData::VaultPublicKey { role, fingerprint, spki } => println!("{} {fingerprint} {spki}", role.name()),
        ResponseData::VaultSigningGrants(keys) => {
            for key in keys {
                println!("{} {} {}", key.item_id, key.role.name(), key.fingerprint);
            }
        }
        ResponseData::VaultSignature { signature, .. } => println!("{signature}"),
        ResponseData::VaultReserved { ssh_fingerprint: Some(id) } => println!("Reserved for releases. SSH fingerprint {id}"),
        ResponseData::VaultReserved { ssh_fingerprint: None } => println!("Reserved for releases."),
        ResponseData::VaultSnapshot(v) => print_vault(v),
        ResponseData::VaultItem(it) => {
            let sharing = if it.share == VaultShare::Off { "unshared" } else { "shared with project agents" };
            println!("added {} “{}” to {} ({sharing})", it.item_id, it.title, it.tree_id)
        }
        ResponseData::VaultSecret(s) => println!("{}", s.value),
        ResponseData::VaultItemDetail(d) => println!("{}", serde_json::to_string_pretty(d).unwrap_or_default()),
        other => println!("{}", serde_json::to_string_pretty(other).unwrap_or_default()),
    }
}

fn parse_vault_share(args: &[String], at: i64) -> Result<Request, String> {
    let usage = "Usage: oa vault share TREE ITEM… [--for 1h | --off]";
    let tree_id = args.get(2).ok_or(usage)?.clone();
    let (items, options) = args[3..].split_at(args[3..].iter().position(|arg| arg.starts_with("--")).unwrap_or(args.len() - 3));
    if items.is_empty() {
        return Err(usage.into());
    }
    let share = match options {
        [] => VaultShare::On,
        [option] if option == "--off" => VaultShare::Off,
        [option, duration] if option == "--for" => {
            let split = duration.find(|c: char| !c.is_ascii_digit()).ok_or(usage)?;
            let (number, unit) = duration.split_at(split);
            let unit = match unit {
                "m" => 60_000,
                "h" => 3_600_000,
                "d" => 86_400_000,
                _ => return Err(usage.into()),
            };
            let end = number.parse::<i64>().ok().filter(|n| *n > 0)
                .and_then(|n| n.checked_mul(unit)).and_then(|ms| at.checked_add(ms)).ok_or(usage)?;
            VaultShare::Until(end)
        }
        _ => return Err(usage.into()),
    };
    Ok(Request::VaultShare { tree_id, item_ids: items.to_vec(), share })
}

fn print_vault(v: &olo_armada_proto::VaultSnapshot) {
    use olo_armada_proto::VaultStorage;
    match v.storage {
        VaultStorage::Moving => { println!("Armada is moving this host’s Vault."); return; }
        VaultStorage::Unavailable => { println!("The Vault service is unavailable."); return; }
        _ => {}
    }
    if let Some(became) = v.became_shared.as_ref().filter(|b| !b.shell_told) {
        println!("{}\n", became.said());
    }
    if v.items.is_empty() {
        println!("Project {}’s Vault has no items to list.", v.tree_id);
        println!("  oa vault add {} TITLE --username U --password-stdin", v.tree_id);
        return;
    }
    let items = v.items.len();
    println!("Project {}’s Vault · {items} item{}", v.tree_id, if items == 1 { "" } else { "s" });
    let at = olo_armada_proto::now_ms();
    let rows: Vec<[String; 7]> = v.items.iter().map(|it| {
        let or_dash = |s: &Option<String>| s.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or("–").to_owned();
        let shared = match it.share {
            _ if !v.shared_with_project => "Lead only".into(),
            VaultShare::On => "On".into(),
            VaultShare::Until(end) if end > at => format!("Until {} {}", day_of(end), clock_of(end)),
            _ => "Off".into(),
        };
        [it.item_id.clone(), it.title.clone(), shared, or_dash(&it.username), or_dash(&it.url),
         if it.added_by_agent { format!("agent {}", it.created_by) } else { it.created_by.clone() }, day_of(it.created_at)]
    }).collect();
    let heads = ["ID", "TITLE", "SHARED (UTC)", "USERNAME", "FOR", "ADDED BY", "ADDED (UTC)"];
    let caps = [usize::MAX, 32, usize::MAX, 28, 36, 20, usize::MAX];
    let cut = |text: &str, cap: usize| if text.chars().count() > cap { format!("{}…", text.chars().take(cap - 1).collect::<String>()) } else { text.to_owned() };
    let widths: Vec<usize> = (0..heads.len()).map(|c| rows.iter().map(|r| cut(&r[c], caps[c]).chars().count()).chain([heads[c].len()]).max().unwrap_or(0)).collect();
    let line = |cells: [&str; 7]| {
        let padded: Vec<String> = cells.iter().enumerate().map(|(c, text)| format!("{:<w$}", cut(text, caps[c]), w = widths[c])).collect();
        println!("  {}", padded.join("  ").trim_end());
    };
    line(heads);
    for row in &rows {
        line(row.each_ref().map(String::as_str));
    }
}

/// The day of `ms` since the epoch, in UTC: `2026-12-08`.
fn day_of(ms: i64) -> String {
    // (Howard Hinnant's days-to-civil.)
    let z = ms.div_euclid(86_400_000) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// The time of day of `ms` since the epoch, in UTC: `00:50`.
fn clock_of(ms: i64) -> String {
    let secs = ms.div_euclid(1000).rem_euclid(86_400);
    format!("{:02}:{:02}", secs / 3600, secs % 3600 / 60)
}

fn parse_on_off(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "1" | "yes" | "enable" => Some(true),
        "off" | "false" | "0" | "no" | "disable" => Some(false),
        _ => None,
    }
}

fn run_interactive_provider_login(cli: CliKind) -> i32 {
    use std::io::{self, Write};
    let sock = match crate::server::client_socket_path() {
        Ok(sock) => sock,
        Err(why) => {
            eprintln!("error: {why}");
            return 2;
        }
    };
    let uid = unsafe { libc::getuid() };
    let handle = std::env::var("USER").unwrap_or_else(|_| format!("uid-{uid}"));
    let caller = CallerContext {
        user: Some(UserIdentity { handle: handle.clone(), email: String::new(), display_name: handle, auth_level: AuthLevel::LocalPeer { uid } }),
        pid: Some(std::process::id()),
        ..Default::default()
    };
    let rpc = |id: u64, request: Request| unix_rpc(&sock, &RpcEnvelope { id, caller: caller.clone(), request });

    let mut sess = match rpc(1, Request::ProviderLoginStart { cli }) {
        Ok(r) if r.ok => match r.data {
            Some(ResponseData::AgyLoginSession(s)) => s,
            _ => {
                eprintln!("error: unexpected response from olo-armadad");
                return 1;
            }
        },
        Ok(r) => {
            eprintln!("error: {}", r.error.unwrap_or_else(|| "failed to start sign-in".into()));
            return 1;
        }
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };

    let mut seq = 2u64;
    for _ in 0..40 {
        if sess.auth_url.is_some() || matches!(sess.state, AgyLoginState::Completed | AgyLoginState::Failed | AgyLoginState::Cancelled) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
        if let Ok(r) = rpc(seq, Request::AgyLoginPoll { login_id: sess.login_id.clone() })
            && let Some(ResponseData::AgyLoginSession(s)) = r.data
        {
            sess = s;
        }
        seq += 1;
    }

    let Some(ref url) = sess.auth_url else {
        eprintln!("error: {}", sess.error.unwrap_or_else(|| "did not receive OAuth URL".into()));
        return 1;
    };

    println!("\nOpen this URL in your browser to sign in to {}:\n\n  {url}\n", cli.as_str());
    if let Some(ref dc) = sess.device_code {
        println!("Enter this one-time code in your browser:  {dc}\nWaiting for approval…");
        for _ in 0..240 {
            if matches!(sess.state, AgyLoginState::Completed | AgyLoginState::Failed | AgyLoginState::Cancelled) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
            seq += 1;
            if let Ok(pr) = rpc(seq, Request::AgyLoginPoll { login_id: sess.login_id.clone() })
                && let Some(ResponseData::AgyLoginSession(next)) = pr.data
            {
                sess = next;
            }
        }
        if sess.state == AgyLoginState::Completed {
            println!("Signed in as {} (live {} agents restarting seamlessly with verified resume).", sess.email.as_deref().unwrap_or("authenticated"), cli.as_str());
            return 0;
        }
        eprintln!("error: {}", sess.error.or(sess.detail).unwrap_or_else(|| "sign-in failed".into()));
        return 1;
    }

    print!("Paste the authorization code and press Enter (empty to cancel): ");
    let _ = io::stdout().flush();
    let mut code = String::new();
    if io::stdin().read_line(&mut code).is_err() || code.trim().is_empty() {
        let _ = rpc(seq, Request::AgyLoginCancel { login_id: sess.login_id });
        println!("Cancelled. Existing account unchanged.");
        return 1;
    }

    match rpc(seq, Request::AgyLoginSubmitCode { login_id: sess.login_id.clone(), code: code.trim().to_owned() }) {
        Ok(r) if r.ok => {
            if let Some(ResponseData::AgyLoginSession(mut s)) = r.data {
                for _ in 0..60 {
                    if matches!(s.state, AgyLoginState::Completed | AgyLoginState::Failed | AgyLoginState::Cancelled) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    seq += 1;
                    if let Ok(pr) = rpc(seq, Request::AgyLoginPoll { login_id: s.login_id.clone() })
                        && let Some(ResponseData::AgyLoginSession(next)) = pr.data
                    {
                        s = next;
                    }
                }
                if s.state == AgyLoginState::Completed {
                    println!("Signed in as {} (live {} agents restarting seamlessly with verified resume).", s.email.as_deref().unwrap_or("authenticated"), cli.as_str());
                    return 0;
                }
                eprintln!("error: {}", s.error.or(s.detail).unwrap_or_else(|| "sign-in failed".into()));
                return 1;
            }
            1
        }
        Ok(r) => {
            eprintln!("error: {}", r.error.unwrap_or_else(|| "code submission failed".into()));
            1
        }
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_help_and_parser_keep_a_reason_from_becoming_a_plain_choice() {
        let approve = |options: &[&str]| {
            let mut words = vec!["approve", "site", "ag", "id", "4"];
            words.extend_from_slice(options);
            parse(&words)
        };
        for options in [&["--reason=amber"][..], &["--reason"], &["--reason", ""], &["--reason", "--allow-mode-change"], &["--reason", "amber", "--reason", "blue"]] {
            assert!(approve(options).is_err(), "{options:?}");
        }
        assert!(matches!(approve(&[]), Ok(Request::Approve { choice_index: 4, reason: None, allow_mode_change: false, .. })));
        assert!(matches!(approve(&["--allow-mode-change", "--reason", "amber"]), Ok(Request::Approve { reason: Some(s), allow_mode_change: true, .. }) if s == "amber"));
        let help = verb_help(&["approve".into(), "--help".into()]).unwrap();
        assert!(help.contains("Antigravity") && help.contains("Codex") && help.contains("omit --reason") && help.contains("oa tell"), "{help}");
    }

    #[test]
    fn screen_stop_help_precedes_every_name() {
        let usage = |args: &[&str]| verb_help(&args.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
        for flag in ["-h", "--help"] {
            for args in
                [vec!["screen", "stop", flag], vec!["screen", "stop", flag, "amber"], vec!["screen", "stop", "amber", flag, "blue"], vec!["--json", "screen", "stop", "amber", "blue", flag, "--json"]]
            {
                let text = usage(&args).unwrap_or_else(|| panic!("would dispatch {args:?}"));
                assert!(text.contains("oa screen stop") && text.contains("screen_id"));
            }
        }
        assert!(usage(&["screen", "stop", "help", "amber"]).is_none());
        assert!(usage(&["screen", "start", "amber", "--", "demo", "--help"]).is_none());
    }

    #[test]
    fn tree_restore_and_both_holds_reach_only_the_requested_handles() {
        for verb in ["pause", "drain", "restore"] {
            let request = parse(&["tree", verb, "t", "--handle", "a", "--handle", "b", "--handles=c,d", "--tag", "build", "--account", "old", "--provider", "anthropic"]).unwrap();
            let selector = match request {
                Request::TreeDrain { selector, pause_only, .. } if pause_only == (verb == "pause") => selector,
                Request::TreeRestore { selector, .. } if verb == "restore" => selector,
                _ => panic!("{verb}"),
            };
            assert_eq!(selector.handles, ["a", "b", "c", "d"], "{verb}");
            assert_eq!(selector.tag.as_deref(), Some("build"));
            assert_eq!(selector.provider.as_deref(), Some("anthropic"));
            assert_eq!(selector.provider_account.as_deref(), Some("old"));
        }
    }

    #[test]
    fn tree_restore_never_takes_a_bad_filter_for_the_whole_project() {
        for verb in ["pause", "drain", "restore", "up"] {
            for bad in ["--handl a", "--handle", "--handles ,", "--handles a,,b", "--tag=", "--account --tag x", "--provider=", "--tag a --tag b"] {
                let mut words = vec!["tree", verb, "t"];
                words.extend(bad.split_whitespace());
                assert!(parse(&words).is_err(), "{words:?}");
            }
        }
        assert!(parse(&["tree", "up", "t", "--handle", "a"]).is_err());
        for bad in ["", "old", "old=", "=new", "a=b=c"] {
            assert!(parse(&["tree", "restore", "t", "--swap", bad]).is_err(), "{bad}");
        }
        assert!(matches!(parse(&["tree", "restore", "t", "--swap", "old=new", "--message", "Go", "--stagger-ms", "7"]),
            Ok(Request::TreeRestore { swap_account, message: Some(m), stagger_ms: Some(7), .. }) if swap_account["old"] == "new" && m == "Go"));
    }

    #[test]
    fn an_item_option_never_grants_or_revokes_the_whole_project() {
        for mut args in [vec!["vault", "grant-signing", "site", "qa", "sam/site", "v1"], vec!["vault", "revoke-signing", "site"]] {
            assert!(matches!(parse(&args), Ok(Request::VaultSigningGrant { item_id: None, .. })));
            args.push("--item");
            assert!(parse(&args).is_err());
            args.push("vi-key");
            assert!(matches!(parse(&args), Ok(Request::VaultSigningGrant { item_id: Some(id), .. }) if id == "vi-key"));
        }
        assert!(parse(&["vault", "grant-signing", "site", "qa", "sam/site", "--item"]).is_err());
    }

    #[test]
    fn vault_share_accepts_minutes_hours_days_and_off_and_refuses_ambiguous_deadlines() {
        let parse = |options: &str| {
            let args: Vec<_> = format!("vault share web one two {options}").split_whitespace().map(str::to_owned).collect();
            parse_vault_share(&args, 42)
        };
        for (options, expected) in [
            ("", VaultShare::On), ("--off", VaultShare::Off), ("--for 15m", VaultShare::Until(900_042)),
            ("--for 1h", VaultShare::Until(3_600_042)), ("--for 2d", VaultShare::Until(172_800_042)),
        ] {
            let Request::VaultShare { tree_id, item_ids, share } = parse(options).unwrap() else { panic!() };
            assert_eq!(tree_id, "web");
            assert_eq!(item_ids, ["one", "two"]);
            assert_eq!(share, expected);
        }
        for options in ["--for", "--for 0m", "--for -2h", "--for 1", "--for 1.5h", "--for 2s", "--for 9223372036854775807d", "--off --for 2h", "--for 2d --off"] {
            assert!(parse(options).is_err(), "{options}");
        }
    }

    #[test]
    fn managed_integration_lead_can_prepare_sign_in_without_a_token() {
        let add = ["mcp", "add", "website", "linear", "--url", "https://issues.example/mcp",
                   "--auth", "oauth", "--harnesses", "claude,codex"];
        let request = serde_json::to_value(parse(&add).unwrap()).unwrap();
        assert_eq!(request["params"]["scope"], "project");
        assert_eq!(request["params"]["tree_id"], "website");
        assert!(parse(&[&add[..], &["--token", "made-up"]].concat()).is_err());
    }

    #[test]
    fn managed_integration_scope_survives_the_wire_and_server_arguments() {
        use olo_armada_proto::integrations::{Change, Mcp, Scope, Selection, Skill, Transport};
        let args = ["mcp", "add", "notes", "--project", "website", "--project", "shop", "--command", "notes",
            "--env", "KEY=website=a:token,shop=b:secret", "--harnesses", "codex", "--", "--project", "other"];
        let wire = serde_json::to_vec(&parse(&args).unwrap()).unwrap();
        let Request::Manage { tree_id, selection: Selection::Projects(ids), change: Change::Server(Mcp::Add {
            transport: Transport::Stdio { args, env_bindings, .. }, .. }), .. } = serde_json::from_slice(&wire).unwrap() else { panic!() };
        assert_eq!(tree_id, "website");
        assert_eq!(ids, ["website", "shop"]);
        assert_eq!(env_bindings["KEY"].by_project["shop"].0, "b");
        assert_eq!(args, ["--project", "other"]);
        assert!(matches!(parse(&["skill", "assign", "shop", "notes", "--global", "--harnesses", "pi"]),
            Ok(Request::Manage { scope: Scope::Project, selection: Selection::Global, change: Change::Skill(Skill::Assign { .. }), .. })));
        assert!(parse(&["skill", "remove", "notes", "--global", "--project", "shop"]).is_err());
        assert!(parse(&["mcp", "list", "--global", "--global"]).is_err());
    }

    #[test]
    fn managed_integration_host_needs_no_project_and_preserves_server_flags() {
        use olo_armada_proto::integrations::{Mcp, Scope, Skill, Transport};
        for kind in ["mcp", "skill"] {
            for verb in ["list", "show", "remove"] {
                let mut words = vec![kind, verb, "--host"];
                if verb != "list" {
                    words.push("demo");
                }
                let req = serde_json::to_value(parse(&words).unwrap()).unwrap();
                assert_eq!(req["params"]["tree_id"], "");
                assert_eq!(req["params"]["scope"], "host");
                words.insert(2, "website");
                assert_eq!(serde_json::to_value(parse(&words).unwrap()).unwrap()["params"]["scope"], "host");
            }
        }
        assert!(matches!(parse(&["skill", "import", "demo", "--host", "--from", "source", "--harnesses", "codex"]),
            Ok(Request::Skill { scope: Scope::Host, change: Skill::Import { .. }, .. })));
        let args = ["mcp", "add", "demo", "--host", "--command", "server", "--harnesses", "codex", "--", "--host", "localhost"];
        let Request::Mcp { scope: Scope::Host, change: Mcp::Add { transport: Transport::Stdio { args, .. }, .. }, .. } = parse(&args).unwrap() else { panic!() };
        assert_eq!(args, ["--host", "localhost"]);
        assert!(parse(&["mcp", "list"]).is_err());
        assert!(parse(&["skill", "list", "--host", "--host"]).is_err());
    }

    fn parse(words: &[&str]) -> Result<Request, String> {
        parse_request(&words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn native_goal_keeps_the_objective_out_of_mail() {
        use olo_armada_proto::GoalAction;
        assert!(matches!(parse(&["goal", "update", "orchard", "picker", "Count pears"]), Ok(Request::VerbGoal {
            tree_id, handle, action: GoalAction::Update { text }, ..
        }) if tree_id == "orchard" && handle == "picker" && text == "Count pears"));
        assert!(matches!(parse(&["goal", "show", "orchard", "picker"]), Ok(Request::VerbGoal { action: GoalAction::Show, .. })));
        assert!(parse(&["goal", "clear", "orchard", "picker", "Count pears"]).is_err());
        assert!(parse(&["goal", "set", "orchard", "picker", "clear"]).is_err());
    }

    /// `oa pin answer` takes an answer whose words begin with "--" as the answer, and
    /// `--working` (before the press's flags or after) as words of work, never as an
    /// answer, which would end the press. (Faults: "missing TEXT" for an agent's answer
    /// "--no-verify was the cause"; the words of work sent as the answer.)
    #[test]
    fn oa_pin_answer_tells_an_answer_from_words_of_work() {
        let answer = |words: &[&str]| match parse(words) {
            Ok(Request::PinAnswer { text, working, done, of, press, .. }) => (text, working, done, of, press),
            other => panic!("{words:?}: {other:?}"),
        };
        assert_eq!(answer(&["pin", "answer", "site", "release", "--no-verify was the cause"]), ("--no-verify was the cause".into(), false, None, None, None));
        assert_eq!(answer(&["pin", "answer", "site", "release", "--working", "Building", "--progress", "2/5"]), ("Building".into(), true, Some(2), Some(5), None));
        assert_eq!(answer(&["pin", "answer", "site", "release", "--press", "p-1", "--working", "Building"]), ("Building".into(), true, None, None, Some("p-1".into())));
        assert!(parse(&["pin", "answer", "site", "release", "Shipped", "--working", "Building"]).is_err(), "an answer and words of work at once");
    }

    /// `oa agent add` keeps each `--tag` given: the second was dropped without a word.
    #[test]
    fn oa_agent_add_keeps_each_tag() {
        match parse(&["agent", "add", "website", "b-1", "--tag", "night", "--tag", "api"]) {
            Ok(Request::AgentUpsert { manifest, .. }) => assert_eq!(manifest.tags, ["night", "api"]),
            other => panic!("{other:?}"),
        }
    }

    /// `oa agent add` keeps each `--env` and `--deny-tool`, takes what follows `--` as the
    /// harness's flags alone (`-- --model x` set its model), and refuses by name an option it
    /// doesn't take, one given twice, a variable that is the daemon's to give each run and a
    /// `--cli` it doesn't know (a typo made a Claude Code agent), never saying a value back.
    /// `oa agent set` says what changes, `--` alone taking the flags away.
    #[test]
    fn oa_agent_add_and_set_take_an_entry_whole_and_refuse_what_they_dont_take() {
        let words = [
            "agent", "add", "website", "b-1", "--cli", "codex", "--cwd", "/srv/site", "--env", "API_TOKEN=a=b", "--env", "REGION=eu", "--deny-tool", "Agent",
            "--deny-tool", "Workflow", "--token-pool", "off", "--start", "--", "--model", "x", "--tools", "Read",
        ];
        match parse(&words) {
            Ok(Request::AgentUpsert { manifest: m, start_now }) => {
                assert!(start_now);
                assert_eq!((m.cli, m.cwd.as_str(), m.model.as_deref()), (CliKind::Codex, "/srv/site", None), "a flag after -- was read as an option");
                assert_eq!(m.env.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>(), ["API_TOKEN=a=b", "REGION=eu"]);
                assert_eq!(m.policy.deny_tools, ["Agent", "Workflow"]);
                assert!(!m.policy.allow_token_pool);
                assert_eq!(m.flags, ["--model", "x", "--tools", "Read"]);
            }
            other => panic!("{other:?}"),
        }
        let add = |rest: &[&str]| parse(&[&["agent", "add", "website", "b-1"][..], rest].concat());
        for (rest, said) in [
            (&["--tags", "night"][..], "`--tags` isn’t one of this command’s options"),
            (&["--cwd", "/a", "--cwd", "/b"], "--cwd is given twice"),
            (&["--cli", "codx"], "--cli takes claude, codex, agy, pi or command, not `codx`"),
            (&["--env", "TMPDIR=/var/tmp/x"], "`TMPDIR` is the daemon’s to give each run"),
            (&["--env", "OLO_ARMADA_TREE=billing"], "`OLO_ARMADA_TREE` is the daemon’s to give each run"),
            (&["--env", "ANTHROPIC_BASE_URL=http://127.0.0.1:9"], "the Token Pool’s"),
            (&["--env", "REGION"], "--env takes KEY=VALUE"),
            (&["--env", "9LIVES=x"], "`9LIVES` isn’t a variable’s name"),
        ] {
            let refused = add(rest).expect_err(&format!("{rest:?} was taken"));
            assert!(refused.contains(said), "{rest:?}: {refused}");
        }
        let refused = add(&["--env", "HOME=sk-made-up-0123"]).unwrap_err();
        assert!(!refused.contains("sk-made-up-0123"), "a value was said back: {refused}");

        match parse(&["agent", "set", "website", "b-1", "--env", "REGION=us", "--unset-env", "OLD", "--allow-tool", "Agent", "--untag", "night", "--"]) {
            Ok(Request::AgentSetEntry { env, env_unset, allow_tools, untag, flags, deny_tools, tags, .. }) => {
                assert_eq!((env.get("REGION").map(String::as_str), env_unset, allow_tools, untag), (Some("us"), vec!["OLD".to_owned()], vec!["Agent".to_owned()], vec!["night".to_owned()]));
                assert!(deny_tools.is_empty() && tags.is_empty());
                assert_eq!(flags, Some(Vec::new()), "-- alone didn't take the flags away");
            }
            other => panic!("{other:?}"),
        }
        match parse(&["agent", "set", "website", "b-1", "--tag", "api"]) {
            Ok(Request::AgentSetEntry { flags, .. }) => assert_eq!(flags, None, "flags changed with no --"),
            other => panic!("{other:?}"),
        }
        assert!(parse(&["agent", "set", "website", "b-1"]).unwrap_err().contains("nothing to change"));
    }

    /// A reminder's words and `--now` are read in either order: "--now" before the words
    /// was "missing TEXT", and a word it doesn't know, two TEXTs or a TEXT beside `--file`
    /// are refused, not taken for some of them.
    #[test]
    fn a_reminders_words_and_now_come_in_either_order() {
        let add = |rest: &[&str]| {
            let args: Vec<String> = ["reminder", "add", "website", "b-1"].iter().chain(rest).map(|s| (*s).to_owned()).collect();
            parse_request(&args)
        };
        for rest in [&["Keep the README current.", "--now"][..], &["--now", "Keep the README current."]] {
            match add(rest) {
                Ok(Request::ReminderAdd { text, give_now, .. }) => assert_eq!((text.as_str(), give_now), ("Keep the README current.", true), "{rest:?}"),
                other => panic!("{rest:?}: {other:?}"),
            }
        }
        match add(&["Keep the README current."]) {
            Ok(Request::ReminderAdd { give_now, .. }) => assert!(!give_now),
            other => panic!("{other:?}"),
        }
        for rest in [&["--now"][..], &["--nwo", "Keep it."], &["Keep", "it."], &["Keep it.", "--file", "/var/tmp/x"], &["--file"]] {
            assert!(add(rest).is_err(), "{rest:?} was taken");
        }
        // (Words that begin "--" are refused, and the refusal says how they're given.)
        let said = add(&["--words that begin so"]).expect_err("taken for words or an option");
        assert!(said.contains("--file PATH"), "{said}");
        let edit: Vec<String> = ["reminder", "edit", "website", "b-1", "item-1", "--now", "New words."].iter().map(|s| (*s).to_owned()).collect();
        assert!(parse_request(&edit).is_err(), "an edit took --now, which it can't do");
    }

    /// `oa assist`'s settings of Keep It Going and Auto Approve go as the Advanced window's
    /// (`AgentSetAdvanced`: the daemon refuses what is out of bounds, and an agent's Yes to a
    /// box Claude Code keeps, in words). A value `oa` can't read is refused here, never sent
    /// as none, and they don't go with the switches, a request of another kind.
    #[test]
    fn oa_assist_sends_its_settings_as_the_advanced_windows() {
        let assist = |rest: &[&str]| {
            let args: Vec<String> = ["assist", "site", "b-1"].iter().chain(rest).map(|s| (*s).to_owned()).collect();
            parse_request(&args)
        };
        for name in ["medium", "persistent", "ultra", "default"] {
            let request = assist(&["--model", "gpt-6.3-astra", "--effort", name]).unwrap();
            assert!(matches!(request, Request::AgentSetAdvanced { model: Some(m), effort: Some(e), .. } if m == "gpt-6.3-astra" && e == name));
        }
        assert!(assist(&["--effort", "unknown"]).is_err());
        assert!(assist(&["--effort"]).is_err());
        let set = ["site", "b-1", "--effort", "medium"].map(String::from);
        assert!(agent_set(&set).unwrap_err().contains("oa assist site b-1 --effort"));
        match assist(&["--keep-going-after", "5", "--keep-going-row", "4", "--auto-approve-after", "30s", "--kept-prompt", "yes"]) {
            Ok(Request::AgentSetAdvanced {
                keep_going_after_minutes: Some(5),
                keep_going_in_a_row: Some(4),
                auto_approve_after_secs: Some(30),
                kept_prompt: Some(olo_armada_proto::KeptPrompt::Yes),
                ..
            }) => {}
            other => panic!("{other:?}"),
        }
        for unread in [&["--kept-prompt", "maybe"][..], &["--keep-going-after", "soon"], &["--auto-approve-after", "-1"], &["--auto-approve", "on", "--kept-prompt", "no"]] {
            assert!(assist(unread).is_err(), "{unread:?} was taken");
        }
    }

    #[test]
    fn oa_explains_effort_and_port_forwarding_on_an_older_host_before_sending_edits() {
        use std::io::{BufRead as _, Write as _};
        let dir = crate::test_dir::TestDir::new("host-wire");
        let sock = dir.join("d.sock");
        let daemon = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        for line in [
            "verb site qa set-effort persistent",
            "assist site qa --effort ultra",
            "assist site qa --model gpt-6.3-astra --effort high",
            "port forward site 3000 --to sam",
            "port list site",
            "port edit site id --port 8080",
            "port remove site id",
        ] {
            let listener = daemon.try_clone().unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut line = String::new();
                std::io::BufReader::new(&stream).read_line(&mut line).unwrap();
                let rpc: RpcEnvelope = serde_json::from_str(&line).unwrap();
                let status = serde_json::from_value(serde_json::json!({
                    "version":"old", "protocol_version":1, "pid":1, "user":"kim", "home":"/home/kim",
                    "uptime_secs":1, "trees":1, "live_agents":1, "connected_users":1
                }))
                .unwrap();
                let reply = olo_armada_proto::RpcReply::ok(rpc.id, ResponseData::DaemonStatus(status));
                writeln!(stream, "{}", serde_json::to_string(&reply).unwrap()).unwrap();
                rpc.request
            });
            let request = parse_request(&line.split_whitespace().map(String::from).collect::<Vec<_>>()).unwrap();
            let envelope = RpcEnvelope { id: 1, caller: CallerContext::default(), request };
            let answer = send_with_files(&sock, &envelope, Vec::new()).unwrap();
            assert!(matches!(server.join().unwrap(), Request::DaemonStatus));
            assert_eq!(answer.error_code.as_deref(), Some("host_too_old"));
            let message = answer.error.unwrap();
            if line.starts_with("port ") {
                assert!(message.contains("Update") && message.contains("port"), "{message}");
            } else {
                assert!(message.contains("Persistent") && message.contains("Ultra") && message.contains("Update"));
            }
        }
    }

    /// `oa send … --attach` and `oa pin press … --attach`: the files put for a message or a
    /// press are taken away again where the daemon refuses it, and kept where no answer came
    /// (it may have been taken: taken away, its agent was told of files that weren't there),
    /// and that is said.
    #[test]
    fn a_messages_files_are_taken_away_only_where_it_is_refused() {
        use std::io::{BufRead as _, Write as _};
        let dir = crate::test_dir::TestDir::new("attach-test");
        let sock = dir.join("d.sock");
        let daemon = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let kim = UserIdentity { handle: "kim".into(), email: String::new(), display_name: "kim".into(), auth_level: AuthLevel::LocalPeer { uid: 1000 } };
        let send = RpcEnvelope {
            id: 1,
            caller: CallerContext::default(),
            request: Request::Send {
                selector: olo_armada_proto::TargetSelector { tree_id: "site".into(), handles: vec!["b-1".into()], ..Default::default() },
                text: "Here.".into(),
                envelope: olo_armada_proto::MessageEnvelope::Human { user: kim, place: None },
                pin: false,
                place: None,
                about: None,
                files: vec!["plan.txt".into()],
            },
        };
        // (The daemon: each request read, answered with `answer` where there is one, the
        // connection closed where there is none; what it was asked, kept.)
        let serve = |answers: Vec<Option<&'static str>>| {
            let daemon = daemon.try_clone().unwrap();
            std::thread::spawn(move || {
                answers
                    .into_iter()
                    .map(|answer| {
                        let (mut stream, _) = daemon.accept().unwrap();
                        let mut line = String::new();
                        std::io::BufReader::new(stream.try_clone().unwrap()).read_line(&mut line).unwrap();
                        if let Some(answer) = answer {
                            stream.write_all(format!("{answer}\n").as_bytes()).unwrap();
                        }
                        serde_json::from_str::<RpcEnvelope>(&line).unwrap().request
                    })
                    .collect::<Vec<_>>()
            })
        };
        let asked = serve(vec![None]);
        let said = send_with_files(&sock, &send, vec!["plan.txt".into()]).expect_err("no answer, taken for one");
        assert!(said.contains("may or may not have been taken") && said.contains("b-1's folder (plan.txt)"), "{said}");
        assert_eq!(asked.join().unwrap().len(), 1);
        daemon.set_nonblocking(true).unwrap();
        assert!(daemon.accept().is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock), "its files were taken away");
        daemon.set_nonblocking(false).unwrap();

        let asked = serve(vec![Some(r#"{"id":1,"ok":false,"error":"no","error_code":"refused"}"#), Some(r#"{"id":2,"ok":true}"#)]);
        assert!(!send_with_files(&sock, &send, vec!["plan.txt".into()]).unwrap().ok);
        match asked.join().unwrap().as_slice() {
            [Request::Send { .. }, Request::PastedRemove { tree_id, handle, names, all: false }] => assert_eq!((tree_id.as_str(), handle.as_str(), names.as_slice()), ("site", "b-1", &["plan.txt".to_owned()][..])),
            other => panic!("{other:?}"),
        }

        // (A pin's press with files, `oa pin press --attach`: taken away from its owner's
        // folder where it is refused, as a message's are; and where no answer came, said.)
        let attached = olo_armada_proto::PinAttached { owner: "b-2".into(), files: [("shot".to_owned(), vec!["shot.png".to_owned()])].into() };
        let press = RpcEnvelope {
            id: 1,
            caller: CallerContext::default(),
            request: Request::PinAction { tree_id: "site".into(), name: "bug".into(), action: "send".into(), values: serde_json::Value::Null, attached: Some(attached), grid: None, ticked: None },
        };
        let asked = serve(vec![Some(r#"{"id":1,"ok":false,"error":"no","error_code":"pin_owner_changed"}"#), Some(r#"{"id":2,"ok":true}"#)]);
        assert!(!send_with_files(&sock, &press, vec!["shot.png".into()]).unwrap().ok);
        match asked.join().unwrap().as_slice() {
            [Request::PinAction { .. }, Request::PastedRemove { tree_id, handle, names, all: false }] => assert_eq!((tree_id.as_str(), handle.as_str(), names.as_slice()), ("site", "b-2", &["shot.png".to_owned()][..])),
            other => panic!("{other:?}"),
        }
        let asked = serve(vec![None]);
        let said = send_with_files(&sock, &press, vec!["shot.png".into()]).expect_err("no answer, taken for one");
        assert!(said.contains("the press may or may not have been taken") && said.contains("b-2's folder (shot.png)") && said.contains("`oa pin list site`"), "{said}");
        assert_eq!(asked.join().unwrap().len(), 1);
    }

    /// `oa activity TREE --kind` with no kind is refused: it listed every kind, as if no
    /// `--kind` had been given.
    #[test]
    fn activity_kind_with_no_kind_is_refused() {
        let args = |rest: &[&str]| ["activity", "site"].iter().chain(rest).map(|s| (*s).to_owned()).collect::<Vec<String>>();
        assert!(parse_request(&args(&["--archived", "--kind"])).is_err_and(|e| e.contains("--kind takes a kind")));
        match parse_request(&args(&["--kind", "pin", "--archived"])) {
            Ok(Request::ActivityList { kinds, archived, .. }) => assert_eq!((kinds, archived), (vec![ActivityKind::Pin], true)),
            other => panic!("{other:?}"),
        }
    }

    /// `oa activity TREE --sort who --down --skip 50` asks for the list in that order, past
    /// its first 50; a sorted list paged by `--before`, or `--skip` and `--down` with no
    /// order, is refused rather than listed newest first.
    #[test]
    fn activity_sorted_is_asked_so() {
        let args = |rest: &[&str]| ["activity", "site"].iter().chain(rest).map(|s| (*s).to_owned()).collect::<Vec<String>>();
        match parse_request(&args(&["--sort", "who", "--down", "--skip", "50"])) {
            Ok(Request::ActivityList { sort, skip, before_seq, .. }) => assert_eq!((sort, skip, before_seq), (Some(ActivitySort { by: ActivitySortBy::Who, up: false }), 50, None)),
            other => panic!("{other:?}"),
        }
        match parse_request(&args(&["--sort", "when"])) {
            Ok(Request::ActivityList { sort, skip, .. }) => assert_eq!((sort, skip), (Some(ActivitySort { by: ActivitySortBy::When, up: true }), 0)),
            other => panic!("{other:?}"),
        }
        for refused in [&["--sort", "size"][..], &["--sort"], &["--sort", "who", "--before", "9"], &["--skip", "5"], &["--down"]] {
            assert!(parse_request(&args(refused)).is_err(), "{refused:?}");
        }
    }
}
