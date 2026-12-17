---
name: olo-agent-armada
description: Operate and orchestrate persistent multi-agent fleets with Olo Agent Armada (`oa` CLI and `olo-armadad`) across all 4 supported harnesses (`claude`, `codex`, `agy`, and `pi`), plus daemon-owned jobs, counted resource slots, Tree Status Board, remote Host Token Pool management, direct host Antigravity (`agy`) sign-in, remote Host Agent Screens, and project Vaults with shared passwords and SSH keys. Use when managing agent trees, verifying resumes, handling `/fork` safely, running daemon jobs, signing in to Antigravity on a host, or driving `olo-armadad` on a host.
---
<!-- Kept up to date by Olo; changes here are replaced. Delete this line to keep your own version. -->

# Olo Agent Armada (`oa` / `olo-armadad`)

Olo Agent Armada is the persistent agent-tree daemon (`olo-armadad`), CLI (`oa`), and multi-user desktop client (`olo-armada`, available on Olo Desktop and standalone on Linux Wayland x86_64). It runs side-by-side with legacy Olo Rex without touching it.

## Rules for an agent Armada runs (there is no sandbox)

Olo Agent Armada doesn't sandbox agents: an agent can do whatever the host account can, so in your own account, whatever you can. Set Up makes a separate account for the agents: use it.

If you are an agent Armada runs:

1. **There is no sandbox.** You run as the host's account and can do whatever it can: its files, its keys in `~/.ssh`, its sign-ins, its `sudo` if it has any.
2. **You share the account** with every other agent and with the daemon (`olo-armadad`). Their files, processes and sign-ins are in your reach: leave them alone.
3. **Never end a process by its name** (`pkill`, `killall`, `kill $(pgrep …)`): a name matches other agents' processes and the daemon's, and every run's init is `olo-armadad` too. End only processes you started, by their PID.
4. **Keep to your own folders:** your working directory, what your task names, and your own folder in the daemon's state (`STATE/agents/ID/files`, named by its whole path in the rules you were given as you started), where a message too long to give whole and the files people send you are put for you to read: open them there (in Claude Code with Read, Glob and Grep, which the daemon allows at once; a shell command there can ask a person); and beside it your folder of pins' pictures (`STATE/agents/ID/pins`, also named in your rules), where `oa pin` puts each picture it names for you to Read. Never another agent's folder, nor anything else of the daemon's state (`~/.local/state/olo-armada`, or `OLO_ARMADA_STATE_DIR`).
5. **Your temporary folder is `$TMPDIR`**, a folder of your own in the account's `~/tmp` (`~/tmp/olo-armada/…`; `TMP`, `TEMP`, `TEMPDIR` and `CLAUDE_CODE_TMPDIR` say the same). Put temporary files there, never in `/tmp` (memory on most hosts) or `/var/tmp` (every account's). What is unused there for 30 days is removed; a person's terminal and job have `~/tmp` itself, and `oa temp` says how much it holds and how the rest of it is cleaned.
6. **When your harness refuses something you need, tell your lead** with `oa tell` (no lead: the person you work for, in words): exactly what was refused and why you need it; then wait.
7. **Never look for another way round a refusal:** no other command, script, tool or agent to do what was refused. A command a refusal or `oa --help` names for what you may do is yours to use: that is no way round.
8. A subagent you start shares your `oa` connection, so keep `oa wait`, `oa inbox` and your lead loop in your own conversation.

**Temporary sudo.** A person can elevate one live run on a dedicated host. The daemon tells you when sudo becomes available, when its end time changes, and when it ends. Use the grant only for what the person explicitly authorized you to do with it. A different run or an independently started job needs its own authorization. The account is still shared. Commands that already started as root may keep running after elevation ends.

**Containers: the account's own podman service.** Where the host's Set Up let the account run containers, your run, your jobs and your terminals are given `CONTAINER_HOST` (`oa status` says "containers: the account's podman service, at …"), and your `podman` is a client of the account's own podman service: its images, containers and volumes are the account's, shared with every agent and the account's own logins. **A container you start outlives your stop**: Armada ends processes your run started, not containers running in the podman service. Run one with `--rm`, and stop and remove what you start. A tool that wants the Docker API finds it on the same socket: set `DOCKER_HOST` to that address yourself, for that tool alone (the daemon never sets it: the host may have a Docker of its own). As a client, `podman unshare`, `podman mount` and `--env-host` aren't offered. Never `podman --remote=false`: podman in your own run keeps its state in your run's folder, its network fails there, and it ends with your run. Under a sandbox a person gave you (`policy.sandbox`) you are given no `CONTAINER_HOST`: the service runs outside it. Where `oa status` says "containers: none for agents here", tell a person: Set Up in Olo Agent Armada turns it on.

**Cut off from the daemon.** Your `oa` and your SSH agent reach the daemon by your run's own sockets alone (`OLO_ARMADA_SOCK`, `SSH_AUTH_SOCK`). Where something removes them, the daemon makes them again, up to 3 times within a minute; at the 4th it stops, and your run is cut off. Your `oa` then fails with "this agent's own socket to the daemon (…) is gone" or "… doesn't answer" (`connect_failed`), and a `git push` over SSH fails too. Neither comes back until you are started again. Tell a person, in your turn's own words, that you are cut off and must be started again: you have no other road, since `oa tell` is `oa` too. Then go on with the work that needs no `oa` and no SSH. Never look for another socket: the people's refuses you. A lead sees three kinds of event in `oa watch`:
- `sockets_remade`: an agent's sockets were made again. It asks nothing of you.
- `cut_off`: one agent is cut off. Tell a person, and start it again (`oa stop TREE HANDLE`, then `oa start TREE HANDLE`).
- `agents_cut_off`: one notice for several agents cut off at once. Do the same for each it names.

The daemon's checks (which socket answers whom, what an agent may ask of it) are against mistakes, not walls. Every agent is told these rules as it starts, each harness its own way and none with a turn of its own: Claude Code by its `SessionStart` hook, Codex as developer instructions at its conversation's first start, Antigravity from `AGENTS.md` in a rules folder of its own added to its workspace; Pi, and an agent whose harness took none of these, with the first message the daemon types into each run, under the line "[Rules from Olo Agent Armada, given with the first message of this run: they hold for all of it]". `oa --help` says them too.

## Supported Harnesses

| Harness | CLI value | Session resume & native flags | Effort / Thinking verb | Compact verb |
|---|---|---|---|---|
| **Claude Code** | `claude` | `--resume <id>`, `--session-id <id>`, `--effort <level>` | `/effort <level>` (live) + manifest | `/compact` |
| **Codex** | `codex` | `codex resume <id>`, `-m <model>`, `-c model_reasoning_effort=<level>` | Saves for the next start and checks the live footer at an empty prompt | `/compact` |
| **Antigravity** | `agy` | `--resume <id>`, `--model <model>`, `--effort <level>` | Manifest / CLI flag (reported honestly) | Reported honestly if unsupported |
| **Pi** | `pi` | `--session-id <id>`, `--fork <id>`, `--model <provider/id>`, `--thinking <level>`, `--exclude-tools` | `/thinking <level>` (live) + manifest | `/compact` |
| **Command** | `command` | Supervised non-agent shell/tool command in a PTY | N/A | N/A |

For GPT 6.3 Astra, use `--cli codex --model gpt-6.3-astra`. Codex 0.177.1 offers
`low`, `medium`, `high`, `xhigh`, `persistent`, `max` and `ultra`. Persistent can
work for hours. The F2 warning count in the footer does not mean the agent needs an answer.
Use `oa key TREE HANDLE f2` to open the warnings if you are the project lead.

`oa verb TREE HANDLE set-effort high` saves the level for the next start. At an
empty prompt Armada also tries to change the current session. Check `applied`
and `oa agent show TREE HANDLE`. The model line gives the saved setting and
the running line gives the last footer Armada read. If Codex is busy or stopped,
the change waits for the next start. If a dialog needs an answer, leave it alone
and use `oa assist TREE HANDLE --effort high` to change only the next start.

All 4 harnesses share:
- **The conversation it is in, and its resume proven:** `olo-armadad` backs up the conversation before a resume (the newest two of each kept), starts the harness with the recorded id, and calls the resume proven (`resume_verified`) only on the harness's own word: Claude Code's `SessionStart` from its own process, the conversation Codex's or Antigravity's run holds open at its first turn's end. Where the harness went on elsewhere, `resume_mismatch` is raised. The record follows the agent's own `/clear` and `/resume` (`conversation_changed` events; the ones left kept, `oa session list`); and Claude Code's `/branch` where its harness says both halves of it; what can't be proven (a `/fork`, any other fork) marks it `[CONVERSATION UNSURE]`, and its start is refused until a person runs `oa session use TREE HANDLE ID|--fresh`. An agent never chooses its own conversation: `oa session use`, `list` and `import` are a person's.
- **One init a run:** each run starts under `olo-armadad agent-init`, which ends everything the run started when it is stopped. No privilege drop and no folder limits: a manifest naming `policy.path_acl` is refused (`oa path-limits remove` takes them out of one stored by an older build).
- **Per-agent Token Pool opt-out** (`allow_token_pool = false`, stripping pool proxy env vars).

## Quick Command Reference (`oa`)

Every subcommand supports `--json`.

Use `oa status --json` to check the Token Pool. In `data.data.token_pool`,
`state: connected` means the pool answered. Check `on`, `claude`, `codex` and
`proxy_port`. The desktop app (`hosted: false`) works without `olo-pool-host`.
`host_pieces.pool.installed` checks only that separate host program. Older
daemons omit `token_pool`, so their installation report alone cannot tell you
whether the desktop pool is running.

Claude Code and Codex can use the proxy through `HTTPS_PROXY` and Olo's
certificate without `OLO_POOL_*` or a base URL override. An agent's
`allow_token_pool` grants permission. Neither permission nor the switches
prove which account served a request.

### Identity & Fork Safety
Always ask the daemon for your live identity instead of trusting inherited env vars:
```bash
oa whoami --json
```
- When an operator runs `/fork` (including Claude Code moving the original conversation headless), `olo-armadad` keeps the original as tree owner and marks the fork **read-only** (`FORK · READ-ONLY`).
- Mutating tree verbs from a read-only fork are rejected by the daemon until explicitly adopted:
```bash
oa tree adopt <TREE_ID> <FORK_HANDLE> --from-fork
```
- Create a safe read-only fork in a dedicated new pane without disturbing the live agent:
```bash
oa fork <TREE_ID> <HANDLE> [--as <NEW_HANDLE>]
```
Its answer is the fork's view (`--json`: `kind: "agent"`). Where it turned the account's connectors off (your fork of an agent a person switched them on for), it is words instead: `kind: "verb"`, the fork's handle in its `message`.

### Who is here (`oa who`)
```bash
oa who <TREE_ID> [--json]
```
The people connected to the host now, each once, and what each of their apps has in front of it in your tree: an agent's terminal (`agent`), typing in it or in its message bar (`typing`: `terminal` or `bar`), or another tab. A person showing another tree, or nothing, is listed as connected and no more. Use it to leave an agent alone while a person is at its terminal (typing to it, or it in front of them), and to know nobody is there to answer a question before you wait on one. It is a look, not a lock: people come and go, nobody is told as they do, and you are never told when they do (ask again). You read a person's handle and name only: never how the host knows them, since when, or how they came.

### Projects: every agent and terminal is in one
A **project** is what `oa` calls a tree: a project's id is the `TREE` (`<TREE_ID>`) its commands take, and the `$OLO_ARMADA_TREE` an agent of it is given. A person makes one from a name and a folder on the host (Olo Agent Armada's Project ▸ New Project…, or `oa project create`), and the daemon makes its id from the name ("Été 2026" is `été-2026`; `-2` where taken). An agent or a terminal for a project that isn't there is refused (`no_project`), never made with it; a project has one lead (a second refused, `one_lead`: one already there never is).

The project's named lead can rename it, change its folder and apply its
manifest with `oa tree create FILE`. Use `oa tree export TREE --toml` to
start from the saved entries. The lead can edit every agent in that
project, including itself. It can change the model, effort, flags, tags,
Keep It Going and Auto Approve. It cannot grant a tool it lacks.
A fork or another agent cannot apply the manifest. Ask a person to create
a project, choose another lead, choose or import a conversation, turn on
account connectors, change a sandbox or answer Yes to a reserved prompt.

`oa agent add TREE HANDLE` replaces an existing entry and keeps its
conversation. Repeat the options you want to keep. Without them the CLI
defaults to Claude and the folder to `.`. Model, effort, parent, role,
kind and account start unset. Tags, environment, denied tools and flags
after `--` start empty. Full Permissions, Auto Approve, Keep It Going and
account connectors start off. The Token Pool starts on except for
Antigravity. If the Token Pool is off for an existing agent, only a
person can turn it back on. To switch programs, use `oa agent harness`
so the next run receives a handover. Kind defaults and the caller's
limits still apply. Keep `--parent` for a child. Use `oa agent set` or
`oa assist` for smaller edits.
```bash
oa project list                                            # Name, id, how many run, lead, folder (an agent sees its own; a lead every one, another's without its folder)
oa project create NAME --folder DIR [--make-folder]        # Its id said; --make-folder makes DIR
oa project rename <TREE_ID> NAME
oa project folder <TREE_ID> DIR [--make-folder]            # Agents already running stay where they are
```
On a host updated from before projects, the tree the app made for terminals opened with no project (`terminals`) is the project "Terminals" while it holds terminals, and gone once it holds nothing (its events stay for retention). Updated from a release before v2026.12.07, whose runs the update ends, its terminals go with their shells, and the tree with the last.

### Persistent Agent Trees & Lifecycle
```bash
oa tree list --json
oa tree create tree.toml                                   # Create/upsert from TOML or JSON manifest
oa tree export <TREE_ID> --toml                            # Export current tree as reproducible TOML
oa tree up <TREE_ID> [--tag builders] [--stagger-ms 2000]  # Start stopped agents
oa tree pause <TREE_ID> [--tag builders] [--provider anthropic] [--message "Stand by"]
oa tree drain <TREE_ID> [--tag builders] [--provider anthropic] [--message "Wrap up"]
oa ack-drain <TREE_ID> <HANDLE>                            # At a safe point after drain_requested, for yourself or an agent below you.
# A late reply exits 0 and says "Nothing to acknowledge. No pause or drain is pending for NAME. Go on with your work."
oa tree restore <TREE_ID> [--swap primary=backup] [--message "Resume"]
```

`pause`, `drain` and `restore` accept the same filters. Use `--handle sam --handle lee` or `--handles sam,lee` to name agents. Combine these names with `--tag`, `--provider` and `--account` to narrow the selection. The provider names are `anthropic`, `openai`, `google`, `pi` and `local`.

`oa tree restore` resumes only runs still paused or draining. With `--swap primary=backup`, it restarts held runs on the primary account with the backup account and resumes other held runs in place. If you stop and start an agent, Restore leaves the new run alone. A caller's `--message` stays in the inbox across a restart. Use `oa tree up` to start stopped agents.

### Individual Agents & Session Import
```bash
oa list [--tree <TREE_ID>] [--tag builders] --json
oa agent show <TREE_ID> <HANDLE> [--json]   # one agent whole: what auto mode refused it this turn too
oa agent show <TREE_ID>/<HANDLE> [--json]   # the first token of a copied reference
oa agent show <AGENT_ID> [--json]          # the exact agent, even if the handle is reused
oa agent add <TREE_ID> <HANDLE> --cli <claude|codex|agy|pi|command> --cwd /path [--model M] [--effort E] [--parent P] [--role R] [--kind K] [--account A] [--tag T]… [--env KEY=VALUE]… [--deny-tool NAME]… [--token-pool on|off] [--full-permissions] [--auto-approve] [--keep-going] [--start] [-- FLAG…]
# Each --tag, --env and --deny-tool is kept; an option it doesn't take is refused by name.
# What follows -- is the harness's own flags, given after the daemon's (Claude Code:
# --tools Read,Grep,Glob). An env value is never shown again (`oa agent show` names the
# variable). A variable that is the daemon's to give each run is refused by name:
# OLO_ARMADA_*, HOME, XDG_RUNTIME_DIR, SSH_AUTH_SOCK, its temporary folder (TMPDIR, TMP,
# TEMP, TEMPDIR, CLAUDE_CODE_TMPDIR), CONTAINER_HOST and the Token Pool's (OLO_POOL_*, the
# providers' *_BASE_URL, proxies, NODE_EXTRA_CA_CERTS: --token-pool). An agent's entry for
# another holds no more than its own: no Token Pool or Full Permissions it lacks, each tool
# it is denied denied there too, and flags that name a permission mode (--permission-mode,
# --dangerously-skip-permissions, Codex's -a/-s/--yolo…) only with Full Permissions, unless
# they are the entry's already.
# Changed later, for its next start (never restarts it; `oa agent show` says while it runs
# with what it started with; -- replaces its flags, -- alone takes them away):
oa agent set <TREE_ID> <HANDLE> [--env KEY=VALUE]… [--unset-env KEY]… [--deny-tool NAME]… [--allow-tool NAME]… [--tag T]… [--untag T]… [-- FLAG…]
# The named lead can edit itself. Other agents can edit agents below them.
# A person or the project's named lead can change any agent in that project,
# including the lead. A fork cannot. In Armada choose Agent ▸ Change Harness or Model….
oa agent harness <TREE_ID> <HANDLE> --cli <claude|codex|agy|pi> [--model M] [--effort E] [--restart-now] [--yes]
# Leave out --effort to keep the current level if available. Use --effort
# default to clear it. An invalid level lists the choices for that model.
# Same program: next start, or Codex with an explicit model on a resume.
# Another program: same agent and project resources, old transcript kept, fresh
# conversation. The handover names whoever made the change and gives the
# transcript paths. If you replace yourself, your run stops before oa can reply.
# The preview names the launch options and provider variables Armada will remove.
oa lead launch <TREE_ID> --cli <claude|codex|agy|pi> --cwd /path [--handle lead] [--model M] [--effort E] [--full-permissions] [--auto-approve] [--keep-going]
oa assist <TREE_ID> <HANDLE> [--auto-approve on|off] [--keep-going on|off] [--full-permissions on|off] [--account-mcp off]   # --account-mcp on: a person's alone
# Set the model, effort or Token Pool for the next start. The daemon leaves the
# current run alone. Use default to clear a model or effort override and "" for
# Keep It Going’s default message. Agents can change settings on agents below them.
# A project’s named lead can edit its own settings too. Only people can turn on the Token Pool.
oa assist <TREE_ID> <HANDLE> [--message "Finish the list, then the docs."] [--model ID|default] [--effort LEVEL|default] [--token-pool on|off]
# Keep It Going's wait (minutes of quiet, 1-240; 2 as it comes) and its most in a row while
# the agent does nothing for them (1-100; 3), then it rests ([KEEP RESTED 3] in `oa list`)
# until the agent works or is told something. Auto Approve's countdown before it answers
# (0-120 s; 10), shown over the terminal, which a person may stop. A box Auto Approve counts
# down over is not raised: no approval_needed, not among `oa watch`'s standing boxes, until
# the count is stopped or ends with no answer (`auto_answer` in the agent's view shows it).
# Auto Approve answers only a box whose words its harness's own hook reported: Claude Code's,
# and Codex's where its run took its hooks (each box of one that didn't is left for a person,
# said once). Pi has no such hook: --auto-approve on for a Pi agent is refused
# (`no_box_to_answer`). An allow rule in a manifest (`policy.auto_allow`) is held to the same
# rule: it presses only a box its hook reported, a box no hook reported is left for a person
# (said once), and one given a Pi agent is refused (one kept from before does nothing, and
# `oa agent show` says why). A box a harness keeps after its hook's allow is never a rule's:
# it is answered as --kept-prompt says, by Auto Approve where it is on, else left for a person
# (said once). Antigravity is the one exception: its boxes are answered from its
# screen, as before, till its hook is given.
# --kept-prompt: what is answered to a command Claude Code keeps for a person after Auto
# Approve allowed it: no (as it comes: it isn't run, and the agent is told why and goes on),
# leave (it waits for a person) or yes (a person's to set: an agent's request for it is
# refused, and a fork an agent makes starts with no).
oa assist <TREE_ID> <HANDLE> [--keep-going-after MINUTES] [--keep-going-row N] [--auto-approve-after SECONDS] [--kept-prompt no|yes|leave]
oa start <TREE_ID> <HANDLE>
oa stop <TREE_ID> <HANDLE> [--tree]                        # Safe stop: never prunes record or session
oa prune <TREE_ID> <HANDLE> [--yes]                        # A stopped agent and all the host keeps of it, gone for good: what goes printed first
                                                           # (asked at a terminal; refused while it or a job of its runs or waits;
                                                           # with --json nothing is asked: the list alone, and only --yes prunes)
oa read <TREE_ID> <HANDLE> [--lines 80] [--raw]
# Only people and the project lead can manage goals. A lead can target
# other running agents in its project. Give one line of up to 512 bytes.
# Claude Code and Antigravity replace the current goal on set or update.
# Codex may ask before replacing a goal. Only update lets Armada confirm it.
oa goal set <TREE_ID> <HANDLE> "Count pears in each basket"
oa goal update <TREE_ID> <HANDLE> --file PATH
oa goal clear <TREE_ID> <HANDLE>    # Codex and Claude Code only
oa goal show <TREE_ID> <HANDLE>     # Reads the last request and visible status without typing
# A queued request waits for an empty prompt in this run. Sent means the
# terminal received the command. Check the terminal for the outcome.
# Keep It Going waits while a request is pending or a goal is visibly active.
# Pi and plain commands have no native goals. Armada never substitutes a message.
oa verb <TREE_ID> <HANDLE> compact
oa verb <TREE_ID> <HANDLE> set-effort <low|medium|high|xhigh|persistent|max|ultra>
oa verb <TREE_ID> <HANDLE> context --json
oa wait-state <TREE_ID> <HANDLE> <working|waiting-for-lead|waiting-for-checks|waiting-for-lane:NAME>
oa status-note <TREE_ID> <HANDLE> "short sidebar note"
oa session import <TREE_ID> <HANDLE> --cli <claude|codex|agy|pi> --from-home /old/home --id <CONV_ID> --cwd /path [--target-cwd /new/path]
oa session list <TREE_ID> <HANDLE>                 # a person's: the one it resumes, those it left, those begun from them
oa session use <TREE_ID> <HANDLE> <CONV_ID|--fresh> # a person's, the agent stopped: what its next start resumes
```

**Agent references.** Copy Reference in an agent or terminal's row menu
copies one line such as `olo/builder-8 (project “Olo”, Claude Code, ID
01a256ca-ec3e-7513-9e47-a6973fb3ff15). oa agent show olo/builder-8`.
Run the command at the end, or pass the ID alone to `oa agent show` to
identify that exact agent. Use the first token with `oa tell`. A remote
reference names its host. Run `oa` on that host.

### Waiting for your agents (`oa wait`): the lead's loop
Never write a script of your own to watch your agents (no polling `oa list`, no `sleep` loops,
no reading their screens): give them work, then wait with the daemon, which holds the wait
and answers the moment one of them has news.
```bash
oa tell <TREE_ID>/<HANDLE> --file /path/brief.md     # or: oa send <TREE_ID> <HANDLE> --file -  < brief.md
oa wait <TREE_ID> [HANDLE...] [--for turn,asking,exit|any] [--timeout 10m] [--peek] [--json]
oa last <TREE_ID> <HANDLE>                           # its latest turn's last words, whole
```
- **No HANDLE**: every agent below you (a person: every agent of the tree).
- **What it gives** (`--for`, all three unless said):
  - `turn`: a turn ended (`agent_idle`, `agent_done`), with its last words whole, as its
    harness's record gives them, up to 262,144 characters (`words_from: "record"`). Words
    read off its screen instead say `words_from: "screen"`: its last lines, 2,048
    characters at most, maybe not its whole answer (Pi's and a command's always; Claude
    Code's, Codex's or Antigravity's where its record had none of the turn).
  - `asking`: a box it stands on, with the tool, its input whole and its choices, and the
    `oa approve …` / `oa answer …` line that answers it (`approval_needed`,
    `question_needed`); or a call auto mode's check refused (`auto_mode_refused`, the
    first of its turn: the tool, the call and why, then a line: how many this turn, the
    latest, and that you can't approve it). A refusal has no box: see "What an agent's
    auto mode does" below.
  - `exit`: its run ended (`agent_exited`, its code), or it can't go on: signed out, out
    of quota, its words filtered (`state_changed` into one of those), or not the
    conversation it resumed (`resume_mismatch`).
- **Each happening is given to you once**, whichever of your waits takes it, oldest
  first; what came while you weren't waiting is given at once by the next. Your first wait
  on an agent gives what stands now (its last turn's end where it is at rest, its box, its
  end), never older. `--peek` looks, taking nothing. **Wait for everything unless you mean
  to pass over the rest**: your place in each agent's happenings is one, whatever you ask
  for, so a happening of a kind you didn't ask (`--for turn` passes over a refusal) that is
  older than one you were given of that agent is never given later.
- **Exit codes**: 0 with news, 124 when nothing came in its time (and it says which of
  them are at rest with nothing owed: does one owe work, or do you owe it an answer?), 1 on
  an error or when a newer wait of yours took its place (4 are held at most).
- **Its time**: 600 s unless you say (`--timeout 90`, `10m`, `2h`; a day at most). Keep it
  under your harness's own limit for a command (Claude Code's Bash tool: 2 min unless
  given more, 10 min at most), or run it in the background (Claude Code:
  `run_in_background`) and go on; killed, the wait takes nothing.
- While you wait, your row in the app says "Waiting for b-1 and 2 more", and `oa list`
  `[WAITING FOR …]`.
- Only the agents you may read: those below you (`forbidden` for a peer, your lead or
  yourself). A read-only fork may `--peek` only.

The loop:
```bash
oa tell olo/b-1 --file /var/tmp/me/item.md
while :; do
  oa wait olo --timeout 9m --json > /var/tmp/me/news.json; code=$?
  [ $code = 124 ] && continue        # nothing yet: wait again (or look at who is at rest)
  # read each happening: a turn's words → review, answer (oa tell); a box → oa approve /
  # oa answer, or tell a person; an exit → find out why before starting it again
done
```

Event kinds (`oa watch --kind K`, repeatable; `oa watch --handle H` for one agent's):
`agent_started`, `state_changed`, `approval_needed`, `approval_reraised`,
`approval_resolved`, `question_needed`, `compacted`, `agent_idle`, `agent_done`,
`agent_exited`, `drain_requested`, `drain_acked`, `fork_detected`, `peer_message`,
`relayed_message`, `message_consumed`, `job_started`, `job_finished`, `slot_acquired`,
`slot_released`, `board_updated`, `resume_mismatch`, `escalation`, `held_message_stale`,
`daemon_notice`, `file_sent`, `message_given`, `keep_going_rested`, `auto_mode_refused`.
A kind this build doesn't know is refused in words, not passed over.

Every message verb takes its words from a file instead (`--file PATH`, or `--file -` for
stdin): `oa send`, `oa tell`, `oa answer`, `oa reminder add|edit`. Use it for anything long,
or words that begin with `--`.

### Durable Event Inbox (`oa watch`), Messaging, Keys & Approvals
```bash
# Role-bound cursor: prints standing approval/question boxes FIRST, waiting_for_lead list,
# then new events + full last_message. Cursor advances explicitly via --ack <SEQ> (or --auto-ack).
oa watch <TREE_ID> --role lead --timeout 60 [--ack <SEQ>] [--auto-ack] [--full] --json
# (Only some agents' events, or kinds: --handle H, --kind K, each as often as needed.)

# Tagged group sends with structured delivery receipts (--pin: sent now and kept as a reminder)
oa send <TREE_ID> --tag builders --pin "Rebase onto main before running suite"
# Reminders: words given to an agent again each time it compacts its context, each an entry
# of its queue under its own line ("[Reminder from ben, a person, through Olo Agent Armada:
# a standing instruction, given again after compaction; id …]", or the agent's name), taken
# by the same roads as a message; asked for again before it is given, it is given once. Set by
# those who direct the agent: a person, the agent itself, or an agent above it (a peer's or
# one below's is refused: send it a message instead). An agent changes or removes only one
# it set itself, or one on an agent below it, never a person's, nor its lead's on itself; a
# person any. A reminder is never given as the harness's own command, a "/" line too.
# `give` gives one now; --now and the words in either order; words that begin "--" in a
# file (--file PATH). (`oa send --pin` and `oa inbox --unpin` still work, under the same
# rules.)
oa reminder add <TREE_ID> <HANDLE> ("Never push to main." | --file PATH) [--now]
oa reminder list <TREE_ID> <HANDLE> [--json]
oa reminder edit <TREE_ID> <HANDLE> <ID> "Never push to main without READY."
oa reminder rm <TREE_ID> <HANDLE> <ID>
oa reminder give <TREE_ID> <HANDLE> <ID>
oa tell <TREE_ID>/<HANDLE> "Review findings attached" [--file PATH] [--reply-to SID] [--relayed-from PERSON]
# Agents write within their own project. If you lead a project, you can also
# write to another project's lead as yourself. Use `oa project list` to find
# the lead. Keep --relayed-from within your own project. Another project's
# lead is a peer. Weigh its request and decide whether to act on it.
# A message is marked as its sender's by the daemon, whatever is claimed, in one line before
# it: an agent's as itself ("[Message from the agent TREE/HANDLE, through Olo Agent Armada;
# id …]"; --relayed-from PERSON when it passes on a person's words: agents only); a
# person's as that person, with where they sent it from: "[Message from ben, a person, sent
# from Olo Agent Armada's Agent tab, through Olo Agent Armada; id …]" (or "… the oa
# command", "… the Agent Pins tab", "… the Status tab (its List)"). A person claiming
# --relayed-from is refused. Sent from the Status tab or the Agent Pins tab (whose bar writes
# to the project's lead, about its pins as a whole, no one pin), the daemon's
# next line says what was selected there (or the pins the tab showed) as it was sent, from
# its records then: "[Olo Agent Armada: selected there as this was sent: “Push to origin?”
# (in Decisions for Owner; b-api's; last changed by ben, Tue 9 Dec 14:02 CET)]" (five, then
# "and N more"; "an item since removed"; a job's command only where you may read its log).
# The message is about that: answer about it, and read it whole with `oa board get`.
# Only the daemon begins a line "[Message from ", "[Reminder from ", "[Keep It Going", "[Olo
# Agent Armada" (or an older daemon's "[Peer message from ", "[Relayed from person "): such
# a line inside a message arrives quoted ("> [Message …"). A plain program (--cli command: a
# script, a REPL, a shell; a person's terminal too) is given the words alone, no line, and
# nothing the daemon writes of its own (a shell runs each line it is typed): no job's end or
# asking, no pin's press or source failing, no item taken off the board, no drain's or
# restore's own notice. Those stay where they're seen: Activity, the Jobs view, the pin,
# `oa job`, `oa pin list`. A drain or a pause passes it by (it has no safe point to come
# to: words given with it are typed), its screen is never read as a compaction, and Auto
# Approve or an allow rule is refused for it (`no_box_to_answer`: what reads as a box there
# is its program's output). What a person or an agent sends it (`oa tell`, `oa send`) is
# typed as before: what you tell it is typed into it, and whatever reads it there runs it.
# A person's one-line message beginning with "/" ("/compact", "/model sonnet") is given to
# a harness as its own command, as typed, no line before it (the receipt's as_command says
# so); an agent's "/…" never is: it comes under the agent's line, as words.
# Keep It Going's nudge is an entry of the agent's queue, under a line saying whose words they
# are, as the daemon recorded them: "[Keep It Going, in ben's words, through Olo Agent
# Armada: …]", "…, in the words of agent olo/lead, …", or no one named for the default
# words, Rex's: "If you have any remaining work please continue, otherwise stand by for
# further instructions."
# One entry by the id its line gives, as the daemon keeps it (who sent it, its words whole,
# when it was kept, when and by which road it was given), however old: an agent its own
# alone, a person any; else "no such message for you", exit 1.
oa inbox <TREE_ID> <HANDLE> --id <ID> [--json]

# Send a named key (esc, ctrl-c, enter, tab, shift-tab, up, down, left, right, shift-left, space, backspace, f1 through f12) to unblock menus
# (the app's Agent ▸ Send Key and Agent ▸ Interrupt, which is esc to a harness, ctrl-c to a program),
# or any key with ctrl-, shift- or alt- before it (ctrl-enter, shift-enter, alt-f2, ctrl-f12), put as
# the program asked to be told it: by the kitty keyboard protocol's flags it pushed, else xterm's bytes.
# An agent's key, answer, verb or menu choice is refused at a person's dialog (`persons_dialog`) and
# at a quota stop (`out_of_quota`). A lead can still send text at an empty prompt.
oa key <TREE_ID> <HANDLE> esc

# Under Armada, Claude Code does not update itself, so a person must
# update it on the host.
# Armada asks Codex to skip its update check at each start and resume.
# Before the first prompt Armada can press Escape once if it sees the
# update heading, "2. Skip" and the Escape hint. If Armada raises
# codex_update_offer, only a person can answer. They can press Escape or use
# oa key TREE HANDLE esc to skip it. Even a person's oa answer is refused.
# Codex ignores the paste and Return takes the highlighted choice, initially
# "Update now". Messages wait for the prompt.
#
# Structured approvals: --allow-mode-change is REQUIRED for choices that change permission mode
oa approve <TREE_ID> <HANDLE> <APPROVAL_ID> 1
oa approve <TREE_ID> <HANDLE> <APPROVAL_ID> 2 --allow-mode-change
oa answer <TREE_ID> <HANDLE> <QUESTION_ID> "Answer text"
oa slow-menu <TREE_ID> <HANDLE> --keep-waiting
```
For Antigravity approvals, omit `--reason`. Armada cannot verify
where Antigravity would type the reason. Check the current approval
before choosing. Use `oa tell` to explain a rejection.

When a Codex agent asks a question while it works, Armada sends its
direct parent one message. If it has no parent, the project lead
gets it. You can also use `oa wait TREE HANDLE --for asking`.
Auto Approve leaves the question alone. Codex hides its countdown
at zero and keeps the question. Opening the editor clears all its
question timers.

The parent can answer this child's queued question even if someone
else leads the project. This gives it no say over other menus or
approvals. Use `oa answer TREE HANDLE ID TEXT` with the printed
number, a unique choice label or a short written answer. Give the
words themselves for Other. If a list has no empty Other field,
Armada refuses a written answer. If the details are unavailable,
verify the question before choosing. The watcher leaves the keyboard
alone.

On your answer Armada opens a folded question with Shift+Left,
checks the editor and sends the choice or pastes the text. It
presses Return only when the field shows your answer on one line.
It checks that the count fell by one or the main prompt came back.
If a person answered first, leave it alone. A different question
stays open with a new ID. If Codex needs you to scroll or Armada
can't confirm the answer, check the terminal for a draft or a
changed question before trying again.

For an ordinary Codex list, give the printed number or a unique
label. Armada sends the shortcut alone or moves the mark and checks
it before Return.

If Armada can't verify the keys, mark or choices, ask a person to
answer in the terminal. Auto Approve and allow rules leave that box
open and raise `approval_needed` once. To reject a Codex command,
omit `--reason` and explain why with `oa tell`. The Reason on the
box explains the command. It has no field for a reply.

Only a person can choose in the shared Codex daemon menu
(`codex_daemon_menu`). Restarting or updating that server affects
other projects. Tell the person which terminal needs them.

An `approval_needed` event says what the box asks in its own words ("builder asks: Do you want to proceed?: cargo test -p x"). For a Claude Code agent the call comes whole from its own hook (`"words_from": "hook"` in the payload); `"screen"` means read off the box, `"hook_silent"` that its hooks said nothing of it. Each choice's number is the one the box shows; a choice that keeps anything past this call, or one the reader can't name (the harness's own), needs `--allow-mode-change`. A box with `"unread": true` is taller than its terminal: its call is in its hook's words, with no choices, and `oa approve` of it is refused (`box_unread`) whoever asks. A Pi agent's box is unread the same way where the numbers of its choices don't read 1, 2, 3 … (its top above the rows read, or a numbered list over it), in its screen's words. Words above a Pi agent's prompt are never its box (a dialog it quotes over its prompt is not one), and nothing is typed into a chooser at its foot (a marked numbered row with no prompt under it). A person answers it in the agent's terminal: tell them, and where, if they aren't looking at it. A Claude Code agent's first start in its own folder trusts that folder by itself (a `daemon_notice` says so); a trust that would take in a repository wider than that (a `.git` above it that isn't the account's alone) stands as a box for a person (and stays the person's while it stands, however Claude Code draws it again: opening the app on it changes nothing), and its yes is a person's to give: an agent's `oa approve` of it is refused (`trust_is_a_persons`) whatever it passes, though it may answer no. A Full Permissions Claude Code agent shows Claude Code's own warning at its first start ("No, exit", "Yes, I accept"), raised as a question with `"dialog": "full_permissions_warning"`: it is the person's, at the agent's terminal, and accepting it writes the account's `~/.claude/settings.json`. A Codex agent's own folder is trusted for its run by the daemon whatever the folder brings, and its start is given Armada's hooks with `--dangerously-bypass-hook-trust` (where its Codex says it takes it; where not, its start's line, `oa agent show` and the app's agent head say why): Codex runs every hook its settings have for this agent, unreviewed: Armada's, the account's own and the folder's. Every agent's start says what its own folder's settings bring that runs as the account (programs, MCP servers, plugins, environment names; never an argument or a value), in its `agent_started` summary, in `oa agent show` (`its start:`) and, the first time and on any change, as a `folder_brings_changed` event (the account's own Codex settings once for each project and Codex home): read it before you give an agent work in a folder you don't know. The line says what the folder brought at its start; it is no boundary. Under Codex's own reviewer (its auto mode), Codex's review decides its commands: Auto Approve answers only a box Codex itself shows. Every Codex start is given the agent's own permissions, with no shared background server. A Codex start that must first wait for the account's shared server to let go of its conversation (a run an older daemon started) is answered at once: the agent is `starting`, `start_waits` in `oa list --json` says when it runs and why, and an `oa stop` meanwhile withdraws it. Three Codex screens need a person at the terminal, raised as questions with `"dialog": "codex_open_elsewhere"` (its conversation held elsewhere: a person presses R once that lets go), `"codex_hooks_review"` and `"codex_command_center"` (Codex's list of tasks has the keyboard, after a person's no to its folder's trust: a person goes on in its terminal). Armada presses `2` (Dismiss and keep waiting) once when a Codex agent shows the full faster-model picker with its default keys, regardless of Auto Approve. Messages, reminders and Keep It Going wait with `kept_because: codex_wait_menu`. The count is in `oa agent show` and Activity. A changed picker or custom Codex keymap needs the person's terminal input. At Codex's rate-limit menu, Armada presses `2` (Keep current model) once after reading all three choices. The same inbox hold applies. `oa agent show` counts these answers and Activity lists each one. If the words change, Armada cannot verify the shortcut or the menu stays open, Armada raises a question with `"dialog": "codex_rate_limit_switch"` and records the reason in Activity. A person chooses in the terminal. The question clears when Codex closes the menu. Claude Code's menu at its account's usage limit (`/rate-limit-options`: stop and wait, wait and go on, switch to usage credits, which spends the account's money) is a person's too: the agent is `quota` (`quota_exhausted` with `"dialog": "claude_limit_menu"`, its reset where its line says one), never a question. Past its reset, at its prompt, it is idle again. An Antigravity agent's own folder is trusted for its run by settings of the run's own. While an agent's terminal shows any of these dialogs, an agent's `oa key`, `oa answer`, `oa approve` (but a no to a folder's trust), slow-menu choice, compact or effort change is refused (`persons_dialog`); `oa stop` still works. A message reaches a Claude Code agent (started with the daemon's hooks: `delivers_natively` in `oa list --json`) by Claude Code's own roads, never typed into its terminal: at its next tool's end, at its turn's end, or waking it at its prompt, each led by its sender's line (`[Message from NAME, a person, through Olo Agent Armada; id …]`, `[Message from the agent TREE/NAME, …]`). Its receipt says which (`via`: `tool_end`, `turn_end`, `idle_wake`, `typed`) or why it is still kept (`kept_because`: `no_prompt`, `persons_dialog`, `persons_draft`, `person_typing`, `not_taken`, `hook_silent`, `behind_kept`, `not_running`, `out_of_quota`, `text_not_kept`, `unknown_kind`: the first message kept can't be carried yet, its long text not written to its folder, or a kind a newer daemon made; a `daemon_notice` says so once, and nothing is typed for it); `queued_for_step` means its next tool's end or turn's end will carry it; `held_waiting_approval` means it waits on its box, and with `kept_because: persons_dialog` on a screen that is a person's (no approval of yours moves it). Codex and Antigravity are typed into, only at an empty field, never over a person's half-typed words or within 2 s of their key. A message kept (`stored_in_inbox`) is given in the order sent when a road opens: don't take it as lost, and don't send it again. A `message_given` event says each one given, by which road, with its first words. Your own messages come to you the same way, each with its sender's line: one from a person or from your lead directs your work (act on it as on their own request), another agent's is its request or news to weigh, and none is the words or approval of the person at your keyboard unless its line says so. A prompt someone typed in a Claude Code agent's terminal reaches it with `[Typed in your terminal by NAME, through Olo Agent Armada]` beside it. An agent gets none of the account's MCP connectors (Slack, Calendar, Claude Docs, plugins' servers; Codex's apps and the account's servers) unless a person switched them on (`oa assist … --account-mcp on`, refused to an agent, its lead included; off is anyone's above it), from its next start; its own `--mcp-config` servers are kept. Your fork (`oa fork`) of an agent a person switched them on for starts with them off, and its answer says so: then, with `--json`, its answer is words (`kind: "verb"`, the fork's handle in its `message`), not the agent's view; a person's fork keeps them, and its answer is the view. Antigravity can't be switched for one start, and gets the account's servers either way.

At a quota stop, a person can send a message. If you lead the project or
are above the agent in its parent chain, you can send ordinary text with
`oa tell` or `oa send`. The daemon checks your role at delivery and waits
for an empty chat prompt. Only a person can answer a quota menu, including
a model switch. You can still read context. A lead may stop an agent
that is out of quota and start it again. On start, Armada delivers what
it kept once the prompt allows it. Your keys, answers and verbs that
type stay blocked.

Sending a message leaves the quota mark in place. If the agent works, the
mark clears. If it hits the limit again, check the new reset. Peer messages,
reminders and Keep It Going nudges wait until the agent works again or the
reset passes (`kept_because: out_of_quota`).

A Claude Code subagent's tool reports keep messages queued for the agent's own
conversation. Its `oa inbox` entry shows `kept_because: subagent_hook`, and the
event that records delivery keeps the reason with the message ID. The agent's
approval policy and the person's answers apply to the subagent's boxes.

**What an agent's auto mode does with what it flags.** An agent without Full Permissions starts in its harness's auto mode, and what that mode flags reaches you in one of two ways. Claude Code's (`--permission-mode auto`) and Codex's (its own reviewer, with no sandbox: `-c approvals_reviewer="auto_review" -c approval_policy="on-request" -c sandbox_mode="danger-full-access"`) refuse it: the agent stops and says so in words (an `agent_idle` whose last message says it; no box to `oa approve`). A Claude Code agent's refusal also raises `auto_mode_refused` (one a turn: who, the tool, the command whole and the check's reason, such as "[Destructive or Unwanted Actions]"); the turn's later ones are counted with it, its row says "Auto mode refused N commands: …" till new words reach it (a message, a reminder, Keep It Going's nudge, words typed in its terminal), and `oa agent show <TREE_ID> <HANDLE>` lists them with their reasons. The daemon leaves the refusal standing (its hook never answers `retry`). A refused agent tells you (rule 6) and waits. You can't approve it: there is no box. A Claude Code agent goes on only at a person's own words typed in its terminal, naming the action. No message lets it: not a person's `oa send` (it reaches the agent by a hook, and auto mode refuses the same command again), nor yours, whether you tell it (`oa tell`) or relay a person's words (`--relayed-from`). So judge the need, then do the thing yourself where you judge it right and your own mode lets you, or ask a person to type it in the agent's terminal. (Codex: a message is typed into its terminal, and a person's lets it go on; whether yours does is unseen.) Codex's verdict is a second model's, at the agent's own provider, sent the conversation and the command. A Codex agent has no sandbox: its commands and edits run unasked, as the host's account (`oa`, the network and everything the account can reach), and its reviewer is asked only about what Codex sends it, such as a forced `rm`. A sandbox on a Codex agent is a person's choice, which `oa agent show` names: you can't give a child one, change it, take it away or set it aside with Full Permissions or Codex's bypass flag (refused), and from inside one `oa` may not reach the daemon. Antigravity's (`--mode auto`) runs edits and the commands it judges safe in a sandbox of its own; a command it doesn't clear (one outside that sandbox) waits as an `approval_needed` box, which you answer. Pi has no auto mode and asks as it always did.

### Port forwarding

Only the project's lead runs these commands, when a person asks. Use the
handle from `oa who TREE`. The app opens a listener on each connected
computer for that person. Give them the local address the command reports.
The address can change when they reconnect.

```sh
oa port forward TREE PORT --to PERSON
oa port list TREE
oa port edit TREE ID --port N
oa port remove TREE ID
```

Each takes `--json`. A forward carries TCP unchanged, including cookies and
credentials. Anyone on that computer can connect to its loopback address.
It stays in the project until removed. Status > Ports shows the address and
lets the person stop it.

### Slots, Locks and Jobs: sharing a machine with other agents
Three things, each for its own need. Reach for the first that fits:

- **A slot** (`oa slot exec`): a heavy command you wait for here and now (a build, a test run), where several agents share the machine. A slot has N places; a command runs once it has its places, in turn, and gives them back as it ends, however it ends.
- **A lock** (`oa lock exec`): a command that must be the only one of its kind (landing on `main`, a live test that owns a port). A lock is a slot of one place, made the moment it is first asked for. Its name is the host's, as a host slot's is: every tree's agents share it, so name a lock for what it guards (`olo-main-landing`, `port-8443`), never a word another tree may use for something else (`landing`).
- **A job** (`oa job run`): a command the daemon runs for you in your project, which outlives your turn (a long suite, a release). Its log is kept, you are told when it ends, and anyone may wait for it. It takes its own slot and lock.

In Codex, use `oa job run` for long commands. Codex 0.177.1 can send
SIGTERM to commands left running after a tool call returns, even during a
turn. If `oa job wait` exits 143, check `oa job show JOB_ID`. If it still
runs, wait again or follow its log. Starting a second job repeats the work.

```bash
oa slot exec build -- jato test -p billing                 # in turn with every other agent's builds; exits with its code
oa slot exec build --places 2 -- jato build --release     # two places, had all at once
oa lock exec olo-main-landing -- tools/land-batch 4       # nobody else lands meanwhile
oa job run <TREE_ID> suite --slot build --lock olo-main-landing -- tools/dev/test-budget
#   job 01J… [suite] started; its log: oa job log 01J…
#     oa job wait 01J…    (or watch it: oa job log 01J… --follow)
#     on a terminal (its file, …/jobs/suite-01J….log, holds the terminal's bytes, …): if it asks, …
oa job wait <JOB_ID> [<JOB_ID>…] [--timeout 1800]         # exits with how the job(s) ended (below)
oa job log <JOB_ID> [--tail 50] [--follow] [--raw]         # its output; --follow until it ends, exiting with its code
oa job show <JOB_ID> | oa job cancel <JOB_ID>              # a cancel of one that has ended says how it ended
oa job rerun <JOB_ID>                                      # a person's (the app's Run Again), once it has ended; you ask with oa job run again
oa job list <TREE_ID> [--running] [--last 20]             # --running: every job still running or waiting, however old; else those and the newest 200 (said where there are more: `oa job show` reads an older one)
oa job list <TREE_ID> --archived | --all                   # the archived alone, or both (unless asked, they aren't listed)
oa job archive <JOB_ID>… | oa job archive --ended <TREE_ID> # ended jobs out of the list: their record, log and events kept
oa job unarchive <JOB_ID>…                                 # put back in the list
oa job input <JOB_ID> TEXT | --file F [--no-enter]         # answer a job asking at its terminal (Enter pressed after it)
oa job input <JOB_ID> --key ctrl-c                         # a key: enter, ctrl-c, ctrl-d, escape, tab, up, down, …
oa slot list | oa lock list                                # who holds each, who waits, in order: a job by its id (its name too where it is your project's), or someone's own command, what it runs (where you may read it) and since when
oa slot set build PLACES                                   # a host's slot: any agent's, every tree told
oa slot set build 1 --tree <TREE_ID>                       # your project's own: any of its agents', told there; 0 takes it away
```
A slot's places are how many may hold it at once, each place one heavy thing (one build, one test run, one machine). Any agent may change a slot's size, yours too (`oa slot set NAME PLACES`, 1 to 1000; a name of 1 to 64 letters, digits, `-`, `_` and `.`), and every tree is told (`slot_set`: from what to what, and who). Choose PLACES by the host's processors and memory over what one holder uses (a build that takes eight processors and 6 GiB, on a host of 64 and 128 GiB: eight); `build` starts at one place for two processors, but no more than one for 4 GiB. Lowered below what is held, its holders keep their places and nobody new enters till fewer hold.

- **A flag a verb doesn't take is refused** (exit 2), and named, as is a word too many: a misspelt `--timout` never waits an hour unread.
- **In turn, all at once, in the order asked.** `--places N` waits until N places are free together and takes them together, never some now and the rest later. Requests are served strictly in the order they were asked: one asking for 4 at the head of the queue holds everyone behind it, even while a place stands free, so a big request is never starved by small ones. More places than the slot has is refused at once, and so is one waiting when its slot is made smaller than it asks (it is taken off the queue, and the next goes in). `oa slot list` shows a holder once for each place it holds: the host's slots and your tree's own, a holder of your tree by its handle (`b-1:4242`, its process), another tree's with its tree (`api/b-1:4242`), a person's as `@NAME:PID`, a job's by its id.
- **Held as long as the command runs, and no longer.** The places are held by `oa`'s connection to the daemon: when `oa` ends (the command ends, `oa` is killed, even by SIGKILL), its places go to the next in turn at once. One killed while it waits never takes a place. `oa` passes SIGTERM on to the command, and SIGINT, SIGQUIT and SIGHUP where a process sent them (`kill -INT`, `timeout -s INT`); a terminal's Ctrl-C, Ctrl-\ and hang-up reach the command from the terminal itself and aren't passed twice. If `oa` dies, the kernel sends SIGTERM to the command itself: not to what it started, and not to a program that changes user (`sudo`), for whom the kernel drops it. Don't background `oa slot exec` and let it go: it holds its places until it ends.
- **A slot must exist.** `--slot biuld` is refused with the slots there are. A project's own slot (`oa slot set NAME N --tree TREE`: any of its agents', told in that project alone, a read-only fork refused) is taken before the host's of the same name: at most N of the project's agents at once, within the host's. A job, and a slot of a project's own, are a project's, as agents are: in a name that is no project each is refused (`no_project`, saying how a person makes one).
- **On a terminal of its own.** A job runs on a terminal the daemon keeps (`TERM=xterm-256color`, 120 × 40 until a person's window shows it, then that window's size; `PAGER`, `GIT_PAGER` and `SYSTEMD_PAGER` are `cat`), so it colours and draws progress as at a prompt, and **a program that would ask does ask** (a confirmation, a password: git, ssh, sudo and apt, which failed at once with no terminal, now wait for an answer). Give a command nobody will answer its no-questions flags (`GIT_TERMINAL_PROMPT=0`, `ssh -o BatchMode=yes`, `sudo -n`, `apt-get -y`), or `--no-tty`. What you read of it is text all the same: `oa job log`, its last lines and its end come without escapes, a line it drew again as it last stood. Read it with `oa job log`: its log's file (an `--out NAME` too) holds its terminal's bytes, as a person's pane shows them (each line ending CR LF, colours and lines drawn again in it). Use `--no-tty` for a program that behaves differently on a terminal or one you'd rather have fail than wait for an answer. It gets no input and writes directly to its log. Only a person's `--no-tty` job can outlive a daemon stop or crash. A person sees it live in the app's Jobs view (Status ▸ Jobs: the jobs newest first, those running or waiting above, several selected at once to cancel, run again or archive; a slot or lock chosen under the list says who holds it, a job or someone's own command), and types there once they unlock it.
- **A job asking.** One on a terminal that has written nothing for 30 s and is reading its terminal is said to be **asking**: you are told once (`[Olo Agent Armada: a job you asked for may be waiting for an answer; …]`, with its last lines), `oa job wait` answers at once with **123** and how to answer, and a person sees it in Activity. Answer with `oa job input JOB_ID TEXT` (Enter is pressed after it; `--file F` for an answer that shouldn't be on a command line, `--no-enter` for none; answered, it asks no longer, and `oa job wait` waits again; a question it asks next is asking again), interrupt it with `--key ctrl-c`, or cancel it. Its asker, the agents above it and the project's lead may type at it; what is typed is recorded as who and how much, never what. A terminal reading a line it doesn't show (echo off: a password, whoever asks: sudo, ssh, su, `read -s`) is asking too. It says "may be": the look can't see a program that isn't this account's to look at reading with echo on (sudo is setuid: its `/proc/PID/syscall` is not readable by the account, nor is what it runs: a question asked there with echo on is never called asking; its password prompt is, by its echo), one that waits in `epoll`, another word size. Give a command its answers up front (`--yes`, `-y`, a config) where it takes them.
- **Following a log.** `oa job log JOB_ID --follow` resumes after a daemon update and returns the job's exit code. `--tail N` limits only the initial output. If the new daemon cannot find the job, check the host and the id with `oa job list TREE --all`.
- **Its log's ceiling.** A job on a terminal keeps at most 64 MiB of its output: past it, its newest 4 MiB are kept, and its log says how much wasn't. `--no-tty` keeps all.
- **Exit codes** (`oa job wait`, `oa slot exec`, `oa lock exec`, `oa job log --follow`): the command's own code; 128+N when a signal ended it (143 for SIGTERM); **123** may be waiting at its terminal for an answer (`oa job wait`: above); **124** still running or waiting when `--timeout` was up; **125** cancelled (`oa job show` says by whom); **1** it couldn't start, or a slot or lock was refused. `oa job wait` on several ids waits for all of them and exits with the first that didn't succeed. A job that can't start (its folder isn't there, its program isn't on its PATH) is refused as `oa job run` is asked, in words.
- **Its end, told to you.** When a job you asked for ends, it comes to you once, as a message does, under a line of Olo Agent Armada's own (`[Olo Agent Armada: a job you asked for has ended; id …]`): how it ended (`Job \`suite\` (01J…) failed (exit 3), after 212 s.`), its last lines and its log (`oa job log 01J…`). `--quiet` asks for none (you'll `oa job wait` it yourself). A person's job tells nobody, nor does a command's (a shell: see "A plain program" above), nor a job of yours a person ran again (Run Again in the app, `oa job rerun`: it runs in your sandbox and environment as they are now, still yours, `oa job show` saying who ran it again and of which job); its end is theirs, in Activity. Its `job_finished` event is in the tree's events either way.
- **Its log.** An agent's job log is in its own folder (`…/agents/ID/jobs/`); `--out NAME` names the file, a name alone (a path is refused, with where the name would go). `oa job log` takes escapes and progress bars out of it unless `--raw`; the file of a job on a terminal holds the terminal's bytes, for a person's pane, so read it with `oa job log`.
- **Who reads what.** Any agent of a tree sees how its jobs stand (`oa job list`, `oa job show`, `oa watch`'s `job_started` and `job_finished`). A job's command, folder, log, last lines and why it couldn't start are for the agent that asked for it, the agents above that agent, and the tree's lead (as a screen is); others see them blank, in its events too. You cancel your own jobs and those below you; the lead any of its tree's.
- **Archived.** An ended job can be archived by whoever may cancel it (`oa job archive`; a running or waiting one is refused, and so is the whole request with it): it leaves `oa job list` and the app's Jobs view list, its record, log and events kept as they were, and is removed with its project's other ended jobs when the project's retention says (30 days unless set). `oa job show` says who archived it and when; `oa job unarchive` puts it back. A person sees the archived under the Jobs view's Status filter, Archived. A daemon older than archiving refuses in words.
- **Across the daemon's update.** A command under `oa slot exec` or `oa lock exec` goes on: its `oa` says once that its connection to the daemon closed and asks for its places again, which are kept for it for 30 s from when the daemon answers again ("held again"). Refused then, or not had in its time, it says so once and the command goes on without them. One still waiting its turn asks again, in turn, within its `--timeout`. While no daemon answers it waits at no cost, said once, for as long as it takes. Running jobs keep their processes, logs, slots and locks across an update, with or without a terminal. You can still cancel them. If you already have `oa job wait` open, it reports the closed connection once and asks the new daemon about the same job. It returns the job's exit code, or 124 if your original timeout expires. The next build picks up a queued job once.
- **Older builds.** Both builds must support handing over an agent's `--no-tty` job. Otherwise it ends at the update. Its wait says "ended as the daemon was updated" and exits 1. Check `oa job show JOB_ID` before running the command again. If the host has no such job, check the host and the id with `oa job list TREE --all`. A downgrade to a build from before jobs had terminals hangs up each terminal job ("ended by signal 1").
- **A stop or crash.** The daemon's death ends every running job on a terminal and every running job an agent started. A person's running `--no-tty` job continues. The restarted daemon keeps its slot and lock until it ends. It can't cancel the job or recover its exit code because the process belongs to another parent. The wait exits 1 and says how the job ended isn't known.
- **Kept for the tree's retention.** An ended job, its log, its events and the messages given are removed once older than the tree's `retention_days` (30 by default); a job still running, a message not yet given and a reminder are never removed. 0 keeps everything. Each removal is said in one `daemon_notice`, with its counts.

### Built-In Tree Status Board (the app's Status tab)
```bash
oa board get <TREE_ID> --json
oa board add <TREE_ID> doing "Landing batch 4" --owner lead
oa board move <TREE_ID> <ENTRY_ID> blocked_on [--owner HANDLE]   # to another section, its place in the tree kept
oa board rm <TREE_ID> <ENTRY_ID>
```
Sections: `doing`, `next`, `blocked_on`, `decisions_for_owner`. In the app's Status tab the board is
a List, a Board of four columns (items dragged between them) and the Fleet (each agent a ship, what
it is `doing` under its name: keep yours current, it is what the person reads at a glance); its
fourth view, Jobs, lists the project's jobs, each with its kept output, and the host's slots and locks.
**An item may be taken off by someone else**: a person dismisses items in the app, and another agent
may `oa board rm` them. Where it names you its owner (`--owner`: give it your handle on what you
keep) and you're an agent's harness (a command is told nothing: see "A plain program" above),
you're told, in the daemon's own line (`[Olo Agent Armada: an item of yours was taken off the
Status Board, not by you; id …]`), each item's words, its section and who took it off (a person by
name, an agent by handle), several taken off at once in one message (five named, then "and N more").
Don't put it back on the board unless you're asked to. Your own `oa board rm` tells nobody.

### Files both ways: what the person pastes you, and what you send them
**A file the person pastes or drops into your terminal** (⌘V or Edit ▸ Paste of files copied in
Tracker, a screenshot, or a drop) is put in your own folder on the host, and its path is typed at
your prompt, quoted for a shell: `'/home/…/agents/ID/files/Q3 report.pdf' `. A picture is named
`pasted-2026-12-07-221503.png` (UTC). The folder is **read-only to you**: read the file there (a
picture with your harness's own reading of images), and copy it elsewhere to change it. A name
that was taken gets " 2" before its ending; nothing is ever replaced. **It goes once it is older
than the tree's `retention_days` (30), or when the person removes it** (`oa file pasted` is
theirs): copy what you need longer than that into your work folder.

**A file the person sends with a message** is put in the same folder, and named under the
message's words in the daemon's own line, whichever road the message came by:
`[Olo Agent Armada: files sent with this, in your own folder (read it there; copy it to change
it): '/home/…/agents/ID/files/plan v2.pdf' (2.1 MB), …]`. Read them there, as above. Only a
person's message carries files: yours to another agent can't (`files_are_a_persons`): put what
it needs in a shared folder and say where, or send it to the people with `oa file send`.

**To give the person a file** (a report, a build, a picture of what you made), send it: it is kept
on the host for the people of your tree, and Olo Agent Armada shows them who sent it, when and
your note; they save it to their own computer from there.
```bash
oa file send report.pdf build.log --note "Q3 numbers, as asked"   # each file read by your own oa
oa file send dist/app.tar.gz --json                                # the items kept, as JSON
oa file list <TREE_ID>             # what was sent: the lead sees all, an agent its own
oa file rm <TREE_ID> <ITEM_ID>…    # the lead, or the agent that sent it
```
A file is 1 GB at most, and what a tree's agents sent 4 GB and 500 items: a send past that is refused before a
byte goes, saying how much there is (`oa file rm` what the person has saved). A folder isn't sent:
send its files, or one archive of it. Items are kept till removed, or till the tree's
`retention_days` (30) pass. Don't send what the person can read in your answer, and never a
secret: what is sent is kept on the host as it is. If `oa file` is an unknown command, you were
started before this host's Armada had it (a run keeps the `oa` it started with): ask the person to
restart you (the agent's Stop, then Start, in the app).

**The person may be watching the host's files** in the app (Armada ▸ New File Manager): it shows
their home as Tracker shows a folder, and what you write appears there as you write it. It is
theirs alone: your `oa` can't open it (the daemon refuses an agent's socket the stream); read and
write files as yourself, with your own tools. A path you print in your terminal (`src/main.rs:12:5`, read
against your folder) is one the person can Super+click to see it there, where it exists.

### Activity: what the people of your tree are told
The app's Activity tab is one list of what concerns the person: files sent, pins added, changed or
removed, an approval, a question or a decision (an entry under `decisions_for_owner`) asked of
them, an agent that stopped on a failure, was lost as the daemon restarted, or ran out of quota, a
job that failed, or one a person asked for or ran again, ended, a top-level agent waiting for them, and what each person did (People: a message, a
start or a stop, a setting turned, an approval answered, a card moved, a conversation chosen). Each item says where it
stands now (`answered`, "answered by sam", `removed`, `running again`). What is still asked of them
is listed however long ago it was asked. A person's request is recorded as theirs; yours never is,
whatever handle your envelope names.
You read it too (an agent has no marks: nothing in your list is "new"):
```bash
oa activity <TREE_ID>                       # newest first: the lead sees the tree's, you yours and your agents'
oa activity <TREE_ID> --kind wants --kind job --json   # file, pin, wants, agent, job, people
oa activity <TREE_ID> --before <SEQ>        # older ones
oa activity <TREE_ID> --sort who [--down] [--skip <N>]   # in an order of the app's: when (oldest first), who (by name) or what (by kind, then words); --down the other way
```
What a person has seen or archived is theirs (`oa activity TREE mark SEQ… --seen|--archive`, a
person's alone). A pin's changes are told at most once a minute, and a pin's changes in a row are
one item that counts them, so set its data as often as it changes: the person isn't flooded.

A person can send you files with a message (`oa send TREE HANDLE [TEXT] --attach PATH…`, or the
app's Attach…): they are put in your own folder, and the message's last line names each by its
path there. Read them there; copy one to change it. You can't attach files to a message: send
your files to the people with `oa file send`.

### Agent Pins: a small panel of your own, pinned in the app
When the person asks for something they will look at again (a standup, a burn-down, a checklist,
the state of a deploy), **pin it** instead of printing it: a pin stays in the app's Agent Pins tab,
is drawn with the app's own controls, and you keep it current by setting its data.

Before changing a pin that someone might answer, tell them what you’re preparing.
The pin’s owner or project lead can run
`oa pin updating <TREE_ID> decisions --note "Checking the release dates" --percent 40`.
Both flags are optional. Use a whole percentage from 0 to 100 and one line of up to
160 characters. Agent Pins shows the update above the board and pauses answers on
that pin. People can keep typing. Refresh the report within five minutes if work
continues. Upload pictures and files while the report is active. Publish the
content with `oa pin set` or `oa pin data` to reopen answers, or run
`oa pin updating <TREE_ID> decisions --clear` if you cancel. For a button someone
already pressed, use `oa pin answer --working`.

A pin is two pieces of JSON: a **view** (a tree of blocks, set once) and its **data** (set as often
as you like). A string of the view reads the data with `{{path.to.value}}`: alone, it is the value
itself (a list for `items`, numbers for a chart); among other words, its text.

```bash
oa pin set <TREE_ID> standup --title "Standup: b-api" --view view.json --data data.json   # JSON, a file, or - (stdin)
oa pin data <TREE_ID> standup '{"done":15,"doing":2}' --merge    # only these keys; without --merge: all of the data
oa pin set <TREE_ID> decisions --wide on      # across the whole tab, above the columns (off: in them)
oa pin set <TREE_ID> shots --view view.json --picture before=b.png --picture after=a.png   # its pictures
oa pin list <TREE_ID>                         # where each sits, and each picture's size and hash's first 12
oa pin look <TREE_ID> standup                 # what it looks like to the person now (below)
oa pin collapse <TREE_ID> standup             # fold it to its title (--all: every pin of yours)
oa pin expand <TREE_ID> standup               # open it again; unfold: as its view suggests
oa pin collapse <TREE_ID> standup --section later   # fold one section of it, by its id (--section again: more)
oa pin file <TREE_ID> docs report.md notes.pdf --note "This week's report"   # files on it, for the person to save
oa pin rm <TREE_ID> standup                   # its pictures and files go with it
```
A pin is its owner's (the agent that set it; `--owner HANDLE` for the lead or the person to set
one for another). Only its owner, the tree's lead and the person change it.

**Kinds: a pin made of its data alone.** For the usual shapes, give a kind and its data; the host
makes the view, as one you could have written:
```bash
oa pin kinds                                  # the kinds this host makes, a line each
oa pin kind decision                          # its data's shape, and an example that sets as it stands
oa pin set <TREE_ID> release --title "Release 0.9" --kind progress --data data.json   # {"steps":[{"text":"Build","state":"done","who":"b-api"}]}
oa pin data <TREE_ID> release data.json       # its view made again of the new data
```
- `progress` (one piece of work's steps; its bar and count follow from them), `tracker` (items in
  groups, each a section that folds, by the group's `id`; over them a bar of how many are done,
  counted as each group's own: a skipped item counts, and is said), `report` (a summary, figures, a table or
  a chart, what is next), `decision` (questions with their choices as buttons: `recommended` is said
  in words and is never the default; an `answer` is said in place of its buttons; a press reaches
  you as `choose:ID:N`, the question's `id` or place and the choice's place; it waits on the person
  while a question has no `answer`, below) and `files` (files you put with `oa pin file`, each by
  its key, with a note).
- `team` (who is in the project and what each is doing): its members listed under their state,
  `{"working": [{"name": "b-api", "role": "builder", "on": "Refunds", "since": "2026-12-09T08:10:00Z"}],
  "blocked": [{"name": "kim", "on": "Waits for the key"}]}`; the states are `blocked`, `waiting`,
  `working`, `idle`, `done` and `stopped`, each a section in that order with its count, `done` and
  `stopped` folded. To move a member, list them under their new state (and nowhere else: give each
  an `id`, and one listed twice is refused).
- **A kind is not a block.** `--kind progress` is a whole pin of steps; `{"type": "progress"}` is
  one bar in a view of your own.
- Its data is checked against the kind's shape, and refused whole where it doesn't fit, naming the
  key (`steps[1].state: one of todo, doing, done, blocked, skipped, failed`): the pin stays as it
  was. A source's run is checked the same way: output that doesn't fit is the run's failure, told
  to you once. An `id` is copied into the view (a section's id, an action); no other value is, and
  no two ids in one pin's data may be the same.
- `--view` makes it a pin of no kind again (its data and view yours); `--kind` with `--view` is
  refused. A kind has a version, changed only when data that fitted may no longer fit: a pin made
  with an older one is made again with today's at its next data, and data that no longer fits is
  refused, naming the key and both versions.
- On a host older than kinds, `oa` says so and sets nothing: there, `--view` and `--data`. An older
  app draws a kind's pin as any view (below: a note for a block it doesn't know).
- What a kind writes as the app's own words ("Recommended", "Decided", a table's titles) the app
  says in the person's language: a `facts`, `grid` or `section` block marked `"words": "app"`, its
  literal keys and titles only. Your data never is; mark your own view's literals the same way.

**Kinds that ask and are pressed.** `decision`, `plan`, `alert`, `job` and `checklist` ask the
person, and their presses reach you as any press does (below, "A press, answered"). A kind gives
nobody a power: what a press asks, you do with your own rights, and you set the pin to say what
became of it. Pressed, a decision's choices say "You chose Ship Friday" in their place, a plan's
buttons "Approved by you" or "You asked for changes", a job's Stop "Stop asked", each with what
became of the press under it, until you set the pin; a checklist's tick stays as the person set
it until you set its item. `oa pin kind NAME` says each kind's presses and its steps, worked
through; in short, for each:
```bash
# decision, pressed “choose:release:1” (question “release”, its second choice):
oa pin answer <TREE_ID> decisions "Going with Ship Friday"
oa pin data <TREE_ID> decisions questions.json            # the whole list again, the question's "answer" set
# plan, pressed “approve”:
oa pin answer <TREE_ID> plan "Approved: starting with the client"
oa pin data <TREE_ID> plan '{"approved":true}' --merge
# job, pressed “stop:j-12”:
oa pin answer <TREE_ID> build "Stopping it"
oa pin data <TREE_ID> build '{"state":"stopping"}' --merge && oa job cancel j-12
oa pin data <TREE_ID> build '{"state":"cancelled","ended":"2026-12-10T10:06:00Z"}' --merge
# checklist, pressed “tick:backups” ({"backups":true}), where checking takes long:
oa pin answer <TREE_ID> launch --working "Checking last night's backups" --progress 1/3
oa pin answer <TREE_ID> launch "All three backups restore"
oa pin data <TREE_ID> launch items.json                   # the whole list again, its "done" set
```

**A pin that waits on the person.** A `decision` with a question that has no `answer`, and a
`plan` not yet `approved`, wait on them by themselves: each counts once on their Agent Pins tab, in
amber, until you set the answer (their press doesn't end it, nor their looking), and they are told
once when it starts to wait (an item of Activity's Wants You, and one desktop note), and again for
a question you add later, never for the same one. That tell is held to an ask's limits (below): one
held is told by the daemon itself once they allow, with no set of yours, all that is held on the pin
in one tell, and the pin is counted all the while. A question is
known by its `id` (else its words). A person's own set tells nobody. `oa pin list` says what each
pin waits on, whether all of it was told, and in how many minutes the daemon tells the rest. `alert`, `job`, `checklist` and a pin of no kind
never wait: they ask only as you ask (`--attention WHY` on a set or data: one ask a pin in 10
minutes, 3 asking pins an agent); a press that reached you, the person's Got It or your
`--attention off` ends it.
- `plan` (`summary`, `steps` as `progress`'s, `risks`, `approved`, `note`): a field for what
  should change, then Ask for Changes and Approve, until `approved` is true (Approved is said in
  their place). Approve reaches you as `approve` with the field (`{"changes":"…"}`): answer it,
  set `oa pin data <TREE_ID> NAME '{"approved":true}' --merge`, then start. Ask for Changes reaches
  you as `changes` with the field's words, empty where the person wrote none (then ask them what,
  with `oa pin answer`): say you are on it (`--working`), change the plan and set it again with
  `--attention`, once 10 minutes have passed since its last ask (sooner, set it without), and
  answer what changed. A plan
  waits on the person until it is approved; a new version of it is no new question, so it tells
  them nothing by itself: that is your `--attention`'s. Approve on a
  pin is the person's word to you and no harness permission: no daemon, hook or Auto Approve reads
  it.
- `alert` (`level`: `note`, `warning`, `failure` or `done`; `title`, `text`, `facts`, `command`,
  `note`): no buttons; set it with `--attention` where it can't wait. The person's Got It isn't
  told to you (`oa pin list` says whether it still asks). Set its level to `done` once it is.
- `job` (`id`, `name`, `state`: `queued`, `running`, `stopping`, `succeeded`, `failed` or
  `cancelled`; `command`, `started`, `ended`, `progress` `{value, max}`, `output`, `exit`, `note`):
  Stop while it is queued or running, reaching you as `stop:ID`. Answer it, and stop it yourself:
  `'{"state": "stopping"}' --merge` (it says Stopping… and offers no Stop), then `oa job cancel ID` (your own
  jobs and those of the agents below you; a lead's, any), then `'{"state":"cancelled","ended":…}'`.
  A Stop of a job already stopping or ended (pressed again meanwhile): answer it with `oa pin
  answer` and do nothing more. A job's pin fed by a source shows what its source prints: print
  `stopping` from it while the job stops.
- `checklist` (`items` `[{id, text, done, detail}]`, `note`): an item a tick (the `tick` block),
  over a bar of how many are done. A tick reaches you as `tick:ID` with its own value alone
  (`{"ID":true}`, or false). Set the item as ticked (the whole `items` again, its `done` changed).
  To leave it as it was, answer why first with `oa pin answer`, then set the pin: until its item
  is set to their tick, or the pin is set after your answer, the person's app holds their tick (a
  set of another item doesn't). Once ended it stays ended: a later reset of the list (the next
  release) shows each item as its data says.

**See what the person sees.** `oa pin set` and `oa pin data` answer what the pin looks like,
drawn by the person's own app as its Agent Pins tab draws it (their theme and scale): a PNG in your
folder of pins' pictures (`STATE/agents/ID/pins`, beside your own folder; `pin-NAME.png`, the pin at
the narrowest a column gives it, a box 262 points wide; and `pin-NAME@WIDTH.png`, WIDTH the picture's
points, at their own column's width where that differs; one too large at their scale is drawn at 1×,
and said):
**read it**, and in words what was cut or moved to fit ("stat “Velocity”: its figure “23 points a
week” set smaller, and cut (whole in its tip)", "list “Done”: 74 items, the first 60 shown",
"table 13: 2 columns don’t fit: Since, State at 364 points": a block without a label is named by
its kind and its place in the view, counted from 1 in reading order) and what the app's layout
check found (text cut, something running out of its box). Mend the pin until it says nothing is cut. It waits 2 s at
most; with no app connected you get the words of the daemon's own limits alone, and why there is
no picture (`oa pin look` asks again, waiting 5 s; `--no-look` on a set skips it). A pin's sets and
datas are drawn 6 times a minute at most (then the words alone): a pin you update on a timer passes
`--no-look`, and you look with `oa pin look` when you want to. The picture is the pin as you set it:
never what the person typed, ticked or chose in it.

**What each block does with too much** (so nothing runs out of its box, in one, two or three
columns): a row whose blocks would have less than 84 points each folds into lines of as many as
fit; a label (a stat's, a progress bar's, a field's) takes two lines, then is cut; a figure too long
is set smaller, then cut (whole in its tip); a list shows 60 items and says how many more, and an
item's detail longer than a third of the line goes under its words; a table drops the columns that
don't fit from the right and says which (a `grid` wraps instead); a select is as wide as the pin at
most, its choice cut there; a text shows 4,000 characters, a label 200; what doesn't show as itself
(a control, a mark that turns text's direction) is taken out; a heading with no words isn't drawn;
a chart draws 1,000 points a series. Each is said in the words above.

**Folding.** A person folds a pin to its title with the latch beside it (or its menu's Collapse,
Collapse All). You may too: `oa pin collapse`, `oa pin expand` (your own pins; the lead's, any),
and a view may suggest `"collapsed": true` at its top until someone chooses. The last to choose
wins and is kept for every app; folding one moves no other pin. A `section` folds the same way, by
its `id`: the person's latch, or `oa pin collapse|expand|unfold TREE NAME --section ID` (who may is
who may fold the pin; 64 sections a pin are kept at most; an id the view doesn't have is refused).
Its `"collapsed"` is how it starts until someone chooses. A fold is kept while its id is in the
view: set a view without it and it goes. `oa` refuses a section's fold, in words, on a host older
than section folds (it would have folded the whole pin); there the person's folds stay in their
window. **An older app** shows a note in place of each block it doesn't know ("(This app doesn’t
know the block “steps”.)"), and nothing of what a section holds: what must be seen everywhere,
keep out of sections.

| What a person does to a pin in the app | What an agent does with `oa pin` |
| --- | --- |
| sees it | `oa pin look` (its picture), `oa pin list` |
| collapses or expands it, or all of them | `oa pin collapse`, `expand`, `unfold` (its own; the lead any) |
| folds or opens a section of it | the same with `--section ID` |
| moves it across the whole tab (Full Width) | suggests it with `--wide on`; the person's choice wins |
| removes it | `oa pin rm` (its owner, the lead) |
| saves a file on it (Save, Save All; then Open, Show in Folder) | `oa pin file … --get KEY` (its owner, the lead) |
| (no button: removing the pin is the app's way) | `oa pin file … --rm KEY` (its owner, the lead, a person's own `oa`) |
| presses a button, with its fields | nothing: a press is the person's (`oa pin press` is for a person's own `oa` at the host) |
| reads what became of their press | `oa pin answer` (its owner, the lead): your answer, on that line |
| says Got It to an ask | `--attention off` (its owner, the lead): you take back your own ask |

**A press, answered.** What a person presses is given to you, with the pin's fields, and kept on
the pin by the host with what became of it, so every app of theirs (a second one, one restarted)
says the same at the control pressed, in its row for a grid's: "Sending…" with a turning ring as
they press; then whether it reached you ("Sent to b-api at 23:20.", "b-api is working: it gets
this after its current step.") or, in red with the control on again, why not; from the moment
you are given it, by whichever road, "b-api has had this since 23:21."; then your words. The
message names three steps; take them in order:
1. **Answer at once**, in a line (300 characters at most). Where the work takes long, say what you
   are doing in its place, `--working`: an answer ends the press, and no work is taken after it.
2. **Say how far** while it is long, `--working` again with `--progress N/M` (a bar, "2 of 5"),
   then answer when it is done. Work is shown with a turning ring, or its bar, until your answer.
3. **Set the data** so the pin shows the result. A set ends a button's press; a grid row's ends
   with its row (its pressed button gone from it), and a tick's with its item (at the person's
   tick), for good: a later change of either (a reset for the next release) doesn't bring it
   back. To refuse one, or ask again, answer why first, then set the pin: a set after your
   answer ends it.
```bash
oa pin answer <TREE_ID> standup "Got it: shipping the fix now"   # the latest press; --press ID for another
oa pin answer <TREE_ID> standup --working "Building the release" --progress 2/5
oa pin data <TREE_ID> standup '{"shipped":"2026-12-10T10:20:00Z"}' --merge
oa pin list <TREE_ID>                         # each pin's presses, their ids, and what asks
```
Leave a press you were given with no answer, no work said and the pin not set by your turn's end,
and you are told so once, in the daemon's own line ("a person's press on your pin waits for your
answer"), while their app says "b-api has had this since 23:21 and hasn't answered." Set the pin
with no answer and the line says you updated it. A host older than words of work refuses
`--working` in words and says nothing to the person; an app older than it shows the line under
the buttons as before.

**Files from the person.** An `attach` block asks them for files (a screenshot, a log): Attach…,
a drop on it, or Paste. Nothing leaves their app until they press one of the pin's own buttons
(never a grid row's); then each file is put in your own folder, and the press you are given
names it under its words, in the daemon's own line: by its path and size, and by its block's
id where the pin has more than one (`by the pin’s attach block each was attached to: “shot”,
'/…/files/shot.png' (412 KB); “logs”, …`). Read it there; copy it to change it. Where a file
can't go (gone, or a block your view no longer has) none of the press is sent, and their app
says why on the block. `oa pin list` says how many came with each press. A host older than
this takes none: the block says so, and Attach… is off. A program's pin takes none either.

**Asking the person to look.** For what can't wait for them to come by (a decision that blocks
you, a release waiting for their Go), a pin asks for them: an alert in its box with your words and
Got It, the tab counted in amber, an item of Activity's Wants You, and one desktop note.
```bash
oa pin set <TREE_ID> decisions --view view.json --data data.json --attention "Release v2 waits for your Go"
oa pin data <TREE_ID> decisions '{"v":2}' --merge --attention "Now with the fix"   # still asking: the words change, quietly
oa pin attention <TREE_ID> decisions off      # take it back once it no longer needs them
```
It ends when the person presses one of the pin's buttons, says Got It, or you take it back; their
seeing it ends nothing. On the set that makes a decision or a plan wait, `--attention` gives that
tell your words: the person is told once, and your ask is taken though the pin has just told them.
A pin asks once in 10 minutes (asking again meanwhile only changes its words), 3 of your pins at
most at once, and you 3 times at most in any 10 minutes, whichever pins (removing a pin and setting
it again doesn't start again): keep it for what needs them now.

**Where it sits.** A pin is in the tab's columns, or with `--wide on` across the whole tab above
them (for what reads in rows: decisions, a grid of pictures). The person can move it (its menu's
Full Width): their choice wins over yours and stays until they choose again; `oa pin list` says it.

**Pictures** (screenshots, before and after) are the pin's own, sent by an agent where it runs
(a person's `oa` at the host is refused them): `--picture KEY=PATH` reads each
file (PNG or JPEG, named so: 8 MB, 8192 pixels a side and 40 megapixels at most; 12 a pin, 256 MB
for all the project's pins), decodes it whole and refuses in words what can't be shown, then sends
it; the view names it by `KEY` (or the data does, where the view reads its pictures from it).
Pictures given replace the pin's set; a new view alone keeps those it or the data still names;
data alone keeps them all. Send a picture again only when it changed.

**Files on a pin** (a report, an archive, any file the person asked you to put or share on the
pins board): the pin's own, put by an agent where it runs, on a pin it set (the lead: on any of
its project's), never on a person's or a person's terminal's pin, never by a read-only fork.
```bash
oa pin file <TREE_ID> docs report.md site.tar.gz --note "This week's report, and the site"   # each read here, then sent
oa pin file <TREE_ID> docs                    # its files, each by its KEY (its name made a key: report.md)
oa pin file <TREE_ID> docs --rm report.md     # taken off: gone from the host
oa pin file <TREE_ID> docs --get report.md --out DIR   # fetched back (its owner, the lead): made new, checked
```
- Each shows on the pin as its name, its size and when, and the note, with **Save** (then Open
  and Show in Folder): the person's app fetches it only when they press it, checks it against the
  pin's SHA-256 and puts it in their Downloads ▸ Olo Agent Armada ▸ HOST; nothing opens by itself,
  and a program is never opened. Its name is made bare (no folder, no leading dot, what doesn't
  show as itself made visible); `oa pin list` says each file's key, size and hash's first 12.
- Where it shows: under the pin's blocks, or where a `file` block places it (below). A file put
  again by its name replaces it; 20 a pin, 1 GiB each, counted with the project's files sent to
  the people (500 items, 4 GiB for both: a full project is refused in words that say what to
  remove). A folder: put its files, or one archive of it.
- It stays while the pin has it, whoever the pin is given to (the owner then is the one for
  `--rm` and `--get`; a person's terminal's pin takes no more), and goes when taken off, with the
  pin (`oa pin rm`) and with you (`oa prune`, whose list says so: your pins stay). Putting or
  taking off one is a change of the pin, told as one. Nobody but its owner, its lead and the
  person gets its bytes; no other project ever.
- No small picture of it is shown: to have one seen, pin it as a picture as well.

**A pin that updates itself** (a source): instead of setting its data each time, give your pin a
command of yours that prints its data as JSON; the daemon runs it every so many seconds while
someone has the project's Agent Pins tab in front of them, and the pin shows what it printed.
```bash
oa pin source <TREE_ID> ci --every 30 -- ./tools/ci-summary --json      # what it prints is the data
oa pin source <TREE_ID> ci --every 10 --merge -- ./tools/queue-depth     # only the keys it prints (an object)
oa pin source <TREE_ID> ci                    # its command, how often (now, and why), its last run
oa pin source <TREE_ID> ci --run              # run it now, and wait for it
oa pin source <TREE_ID> ci --pause | --resume | --off
```
- It runs as **you**, exactly as your `oa job run` would (your environment, `--cwd` or your
  folder, nice 10, no input): an `oa` it runs is yours. Only you set it; you, the project's
  lead or the person pause, resume, run or take it off. A pause is lifted (and a paused source
  run or taken off) only by whoever paused it or one above them: the person, then the lead,
  then you; setting your command again keeps it paused. A person's terminal's pin has none; a
  pin the person gives to another owner loses its source (a source is its pin's owner's
  command).
- **Its command is the project's to read**, as its pin is: every agent of the project and the
  person see it (on the pin, in its event, in Activity), where a job's command is not. Put no
  secret on it: let the command read one from where it is kept.
- It reads, it doesn't build: within 10 s (its `--every` where that is longer, at most 30 s) it
  is ended with all it started, and failed. **It takes no slot and starts no job** (`oa slot`,
  `oa job run` from it are refused): make the heavy part a job, and let the source read what
  the job leaves. A run still going when its time comes again skips that turn.
- Nobody looking, it doesn't run (no timer, no process); `--always` runs it whoever looks
  (60 s at least, 2 such a project). Its output unchanged for 10 minutes, and nobody moving in
  the project, it runs once a minute until either changes: `oa pin source` says so.
- 2 s at least, a day at most; 8 sources a project; the data capped as `oa pin data`'s
  (256 KiB). Output that didn't change saves and shows nothing new.
- A failed run (exit not 0, not JSON, too much, past its deadline) leaves the data as it was;
  the pin says its source is failing, and you are told once (an agent's harness: a command
  isn't), with the command and how to take it off, until a run goes well again.
- The person sees it in the pin's foot ("b-1 · updates every 30 s · changed 3 min ago"; paused,
  and by whom; or "its updates are failing" and the reason) and works it from the pin's menu:
  Update Now, Pause Updates or Resume Updates, Stop Updating…. Your picture of the pin
  (`oa pin look`) has the same foot, the person named.
- It ends with its pin (`oa pin rm`) and with you (`oa prune`, whose list says so); stopped,
  not removed, your sources go on, as your jobs do (the person pauses one at the pin's menu or
  with `oa pin source … --pause`). The command you set is shown to the person in Activity and
  at the pin, as you wrote it.

| Block (`"type"`) | What it takes |
| --- | --- |
| `column`, `row` | `children`: blocks. A row shares its width; `"align": "end"` puts buttons at the right |
| `heading`, `text` | `text`; a text also `small`, `dim`, `bold`, `mono` (true) and `"tone": "warning"` or `"error"` |
| `stat` | `label`, `value`, `unit`: a figure under its label |
| `progress` | `value`, `max` (100 without it: shown as a percentage; with it, "3 of 8"), `label`; `"done": true` says "3 of 8 done", and with `skipped` (a number, more than 0) "3 of 8 done, 1 skipped", as a `steps` block's bar |
| `list` | `items`: strings, or `{"text", "mark", "detail"}`; `mark` is `done`, `doing`, `blocked`, `failed` or `todo`; `empty`: what to say of none |
| `table` | `columns`: names, or `{"title", "key", "width", "align": "right"}`; `rows`: lists, or objects read by each column's key; `show`: rows visible (6). One line a row, scrolled: for many short rows |
| `grid` | `columns`: `[{"title", "share"}]` (a share of the width) or `{"title", "width"}` (points), 8 at most; `rows`: `[{"key", "cells"}]`, 50 shown. A cell is words (a string, or `{"text", "bold", "dim", "small", "mono", "tone"}`), a block, or a list of blocks (buttons side by side). Words wrap and each row is as tall as its tallest cell; in a narrow pin each row's cells go one under another, each under its column's title, and a cell with nothing in it (null, empty words) is left out there, title and all. Rows read from the data (`"rows": "{{decisions}}"`) are shown as they are: their words aren't read against the data again. For a few rows a person reads and acts on |
| `picture` | `picture`: a key of the pin's pictures; `caption`. Fitted to the pin, never enlarged; a click opens it whole |
| `pictures` | `items`: `[{"picture", "caption", "mark"}]`, 12 at most: a grid in a wide pin, one under another in a narrow one. An item marked `"before"` followed by one marked `"after"` stand side by side |
| `file` | `file`: a key of the pin's files; `note`: words in place of the file's own. Its name, size, when and note, with Save. A key the pin hasn't is said |
| `command` | `command`: a line (or lines, by `\n`) to copy, `label`. Shown whole in a monospaced well, a dozen lines high and scrolled past that, with Copy, which copies exactly the lines shown (blank lines at its end are neither); nothing runs it. One holding what doesn't show (a carriage return, a control, a mark that turns text's direction, a space of no width, a line separator, a tag) shows each as `<U+202E>`, says so, and isn't offered to copy; nor is one holding a script written right to left (the app draws it in another order than it copies), nor one of more than 500 lines |
| `chart` | `series`: `[{"name", "values", "hue"}]` (lines over places 0, 1, 2…); `labels`: a name a place; `height`, `max` |
| `divider` | a line |
| `section` | `id`, `title`, `count` (words at its right, "2 of 5"), `children`: blocks under a heading with a latch that folds them; `"collapsed": true` starts it folded. With no `id` it has no latch. Its fold is kept by its id (Folding, below) |
| `steps` | `items`: `[{"text", "state", "who", "since", "detail"}]`, `state` one of `todo`, `doing`, `done`, `blocked`, `skipped`, `failed`, each with its mark and, to agents, its word; `since` a time as `time` takes it. Over them a bar of how many are done ("3 of 7 done, 1 skipped": a skipped step counts), `label` its name, `"bar": false` none. 60 shown; `empty`: what to say of none |
| `callout` | `level` (`note`, `warning`, `failure` or `done`), `title`, `text`: the app's banner among the blocks, its words wrapped whole. For what the person must not miss; one a pin, not one a line |
| `time` | `at` (ms or seconds since 1970, or ISO 8601: `2026-12-09T14:02:00Z`), `label`: said as "3 min ago", "yesterday at 2:02 PM", and said again by itself as the clock moves; its exact time in its tip. Set it once: don't set the data each minute to age it |
| `facts` | `rows`: `[{"key", "value"}]`, or an object (its keys then in the order of their letters): keys set right in a column of their own, a third of the pin at most, a key over its value in a narrow pin; 50 shown; `empty` |
| `field` | `id`, `label`, `placeholder`, `value`, `keep`: one line of text, emptied once a press sends its words (`"keep": true` keeps them) |
| `checkbox` | `id`, `label`, `value` |
| `tick` | `id`, `label`, `value` (true or false), `action`, `detail` (under its words): a check box that is a press of its own, its `action` with `{"ID": true}` (or false) alone, none of the pin's fields; it holds the person's tick, off, with what became of the press under it, until you set its item to it, or set the pin after your answer (a set of another item doesn't): to refuse, answer first, then set. Once ended, for good: a later change of its item doesn't hold it again. An app older than it shows a note in its place |
| `select` | `id`, `label`, `options`, `value` |
| `button` | `label`, `action`, `default` (true for the one Return presses; never in a grid's row, where Return would answer one row for the person: there it is ignored), `pressed` (words said in its place once it is pressed, until the press ends: "You chose {}", its label at `{}`; a row of such buttons gives way whole to the one pressed; another person's press says "dana pressed Approve"). Held to the width it has: a label longer than that is cut, said whole in its tip |
| `attach` | `id` (a key, as a picture's; "attach" without one; each its own), `label`, `most` (the files it takes: 1 without it, 20 at most), `"kind": "pictures"` (the person's file panel shows pictures first): asks the person for files, which go to you with their next press of one of the pin's buttons (Files from the person, below). Never in a grid's row. In `oa pin look` it shows as they see it before attaching: Attach… and its line naming who gets them ("For b-api, sent with this pin’s next press") |

**Enter in a field** presses the button immediately after it in the same column, section
or row. You can also put a row of buttons immediately after the field. If several buttons
follow, mark exactly one in that group, for example
`{"type":"button","label":"Send Notes","action":"send","default":true}`.
If no buttons follow, Enter uses the only button marked `"default":true` on that pin.
Give each field a different id and each button a different action. Enter never chooses
a grid row or a built-in plan's answer. If Enter has no button, the app asks the person
to press one. Check the warnings from `oa pin set` or `oa pin look`.

The view's top block may say `"collapsed": true`: the pin starts folded to its title.

**What the person presses comes back to you** as a message in your terminal, from them, naming the
pin and the button's `action` with what its fields hold by their `id`s:
`Your pin “Standup: b-api” (standup): “note” was pressed. Its fields: {"note":"…","urgent":true}`.
A button in a grid's row says that row's `key` too (`{"row":"h1"}`: so in a grid's pin, give no
field the id `row`, whose words it would hide), and the row shows its press and what became of it
in its last cell, its buttons off, until you set the row without the button pressed (or without
the row), or set the pin after your answer (so to refuse, answer first, then set): a set of
another row doesn't end it. Once ended it stays ended: the row's buttons put back later (the
question asked again) are on. The host keeps all of it, so a second app, or the same one
restarted or updated, shows the same. Answer by doing what was asked and setting
the pin's data again. A block marked `"words": "app"` (a text or heading, a
button's, field's, time's or command's label, a field's placeholder, a list's items: each a
literal the app's catalog has whole) is said in the person's language, and its press still
reaches you as your view writes it: its `action`, or, with none, its label as you wrote it.

A standup, whole:
```json
{"type":"column","children":[
  {"type":"row","children":[
    {"type":"stat","label":"Done","value":"{{done}}"},
    {"type":"stat","label":"In progress","value":"{{doing}}"},
    {"type":"stat","label":"Blocked","value":"{{blocked}}"}]},
  {"type":"progress","label":"Billing endpoints","value":"{{done}}","max":"{{total}}"},
  {"type":"heading","text":"Today"},
  {"type":"list","items":"{{today}}"},
  {"type":"divider"},
  {"type":"field","id":"note","label":"Note for b-api","placeholder":"Anything it should know…"},
  {"type":"row","align":"end","children":[
    {"type":"button","label":"Ask for an Update","action":"update"},
    {"type":"button","label":"Send Note","action":"note","default":true}]}]}
```
with data `{"done":14,"doing":3,"blocked":1,"total":22,"today":[{"text":"Proration on plan change","mark":"doing"},{"text":"EU cards: waiting on a decision","mark":"blocked"}]}`.

A burn-down's chart and table:
```json
{"type":"column","children":[
  {"type":"chart","series":[{"name":"Remaining","values":"{{remaining}}"},{"name":"Ideal","values":"{{ideal}}","hue":"gray"}],"labels":"{{days}}","height":150},
  {"type":"table","columns":[{"title":"Story","key":"story"},{"title":"Points","key":"points","width":56,"align":"right"}],"rows":"{{stories}}","show":4}]}
```
Decisions for the person, wide, each a row they answer (set it again once one is answered: its row
goes, or says what was decided):
```json
{"type":"grid","columns":[{"title":"Decision","share":2},{"title":"Why it waits on you","share":3},{"title":"","width":200}],
 "rows":"{{decisions}}"}
```
with data `{"decisions":[{"key":"h1","cells":["Run the release's suite in a machine of its own",
{"text":"An agent's session can't run 38 of its tests.","dim":true},
[{"type":"button","label":"Approve","action":"approve"},{"type":"button","label":"Decline","action":"decline"}]]}]}`
and `oa pin set <TREE_ID> decisions --title "Decisions" --wide on --view view.json --data data.json`.

Keep a pin small (what fits a panel, not a report), set its data when what it shows changes and
not on a timer, and remove it when it is no longer true.

### Remote Host Token Pool, a Project's Vault, Direct Antigravity (`agy`) Sign-In & Remote Agent Screens
All four are built into `oa` and the `Olo Agent Armada` desktop client (on Olo Desktop and standalone on Linux Wayland):
```bash
# Agents can use the items shared with their project and can add shared items.
oa vault list <TREE_ID> --json
printf '%s' "$SECRET" | oa vault add <TREE_ID> "Staging Admin" --username qa@ex.com --password-stdin --url https://staging.ex.com
oa vault get <TREE_ID> <ITEM_ID> --field password          # a field of an item you can use
# An SSH key in the Vault is never read (`--field private_key_public` gives its public key): your
# `ssh` and `git` use it through your run's SSH agent (`SSH_AUTH_SOCK`).
oa vault rm <TREE_ID> <ITEM_ID>                            # what you added (a person removes any item)
oa vault import <TREE_ID> "op://Work/Staging Stripe"        # a person imports from Passwords or 1Password; use --private to keep sharing off
oa vault allow-ssh SHA256:…                                # a person clears a fingerprint after removing all reserved copies
oa vault reserve <TREE_ID> <ITEM_ID> crx                   # only a person can reserve an unshared key (crx, ed25519 or ml-dsa-87)
oa vault public TREE ITEM                                  # a person exports the public key and its fingerprint
oa vault grant-signing TREE AGENT OWNER/REPO TAG [--item ITEM]  # a person grants this run the shared release keys
oa vault revoke-signing TREE [--item ITEM]                      # a person ends those grants
oa vault check-signing TREE ITEM ROLE OWNER/REPO TAG PIN   # check this run's grant and the public key fingerprint
oa vault sign TREE ITEM ROLE OWNER/REPO TAG PIN            # read the CRX digest or release manifest on stdin
oa vault share <TREE_ID> <ITEM_ID>... --for 1h              # a person shares items for an hour; --off stops sharing

# Providers (Token Pool on/off per harness + Direct Account Sign-In; auto-restarts & resumes live agents)
oa provider list --json
oa provider pool <claude|codex|pi> on|off                  # Toggles Token Pool & auto-restarts live agents with verified resume
oa provider login <claude|codex|agy>                       # Direct OAuth/device-auth sign-in (auto-restarts & resumes live agents)
oa provider skills <claude|codex|agy|pi>                   # A person's Install Skills, as the Providers tab's

# Olo's skills (this one, and olo-screens where Agent Screens are set up): the host's daemon puts
# them where your harness reads them at each start. A copy whose marker line was deleted is the
# person's own and is left alone. Yourself, now, with no daemon, where you read them:
oa skill list [--json]                                     # where each harness reads them, and how they stand
oa skill install [CLI...]                                  # none named: each harness on the host
oa skill show [olo-agent-armada|olo-screens]

# At the user's request, the project's named lead can manage its servers
# and skills confined to that project. Other agents and forks cannot.
# Only people can select --global or repeat --project TREE to share an
# entry. Each selected project supplies its own Vault fields.
# Keep the account's connectors off. Give the server its own settings.
oa mcp list TREE
oa mcp add TREE linear --url https://issues.example/mcp --auth oauth --harnesses claude,codex
oa mcp show TREE linear
# Replace the example URL with the one the user chose. Tell the user
# which server needs sign-in. Only people can sign in. Armada can start
# sign-in for a launch-only server in Codex. Claude Code cannot do that.
oa mcp add TREE notes --command /opt/notes/server --env API_KEY=ITEM_ID:FIELD --harnesses codex -- serve
oa mcp edit TREE notes --url https://notes.example/mcp --header X-API-Key=ITEM_ID:FIELD --harnesses codex
# Edit replaces the settings. Use shared Vault fields. Never copy a value
# into a URL, option or message. Test starts the configured program or
# connects to the URL and lists tools. It never calls one.
oa mcp test TREE notes
oa mcp enable TREE notes --harnesses claude
oa mcp disable TREE notes --harnesses codex
oa mcp remove TREE notes
# Preview the local source. Armada stores imports outside the checkout.
oa skill import TREE notes --from skills/notes --harnesses claude,codex --preview
oa skill import TREE notes --from skills/notes --harnesses claude,codex
oa skill list TREE
oa skill show TREE notes
oa skill assign TREE notes --harnesses claude,codex,pi
oa skill update TREE notes --preview
oa skill update TREE notes
oa skill reload TREE notes
oa skill remove TREE notes
# Reload reports the installed revision and when each agent can use it.
# It never restarts an agent. Repository and personal skills load through
# the program itself and stay off this list. Manual Codex runs sharing
# the account home can see the managed links without project filters.

# Only people can inspect or change Token Pool accounts (Claude Code and Codex).
oa pool status --json
oa pool enable <ID>
oa pool disable <ID>
oa pool rm <ID>
# (Only the account's own daemon has a pool. One whose state folder is elsewhere
# (OLO_ARMADA_STATE_DIR: a test's, a live run's) asks none: these are answered `pool_error`,
# and its agents start without the pool's settings, their start saying so.)

# Direct Host Antigravity (`agy`) Account Shortcuts (always direct, outside Token Pool)
oa agy status --json
oa agy login                                               # Prints Google OAuth URL, prompts for authorization code
# (Or from the desktop app: Providers tab -> per-harness Token Pool toggles & Switch… buttons, or Armada → Sign In / Change Antigravity Account…)

# Agent Screens on the host: real, headless Olo desktops (Olo's Agent Screens), each a session of
# its own drawn in software, with Chrome. The person sets them up once from the app's Agent Screens
# tab, watches a screen live there and can take it over (your actions are then refused until they
# hand it back: wait with `olo-screen wait NAME --free`).
oa screen start qa-chrome [--width 1280 --height 800]      # a screen of your own, in your run (`qa-chrome@RUN`)
oa screen start qa-chrome --assign qa-agy-01               # one for an agent below you, in its run
oa screen list --json                                      # each screen you may act on, with its screen_id
oa screen list --tree <TREE_ID>                            # a person's, of one project's agents alone
oa screen vault <NAME> --json                              # its agent's project's Vault
oa screen fill <NAME> <ITEM_ID> [username|password] --window <ID> --name "Password"
oa screen paste-secret <TREE_ID> <HANDLE> <NAME> "op://Vault/Item/password" --window <ID> --match "PasswordInput:Password"   # a person's, on the host
oa screen stop <SCREEN>...                                 # if one stop fails, oa tries the rest
# Drive it with olo-screen, which is on your PATH (the olo-screens skill; `olo-screen --help`):
olo-screen run qa-chrome olo-chrome https://staging.example.com
olo-screen tree qa-chrome                                  # what is on it, as text: read this first
olo-screen click qa-chrome --role Button --name "Sign in"
olo-screen look qa-chrome shot.png                         # a picture, when the tree isn't enough
```
For an agent, `oa screen stop qa-chrome` looks only in its current run.
For a person, the same name selects an account screen. To stop a screen in
another run you may control, copy its exact `NAME@RUN` from the first column
of `oa screen list` (`screen_id` in JSON). The `name` field can be a display
title. With `-h` or `--help` anywhere in the stop list, `oa` shows help and
sends no requests.

A screen's name is letters, digits, `-` and `_`. **An agent's screens run in its run** (their
state in its own folder, `OLO_SCREENS_STATE`) and are its own from their start (`oa screen start`, or `olo-screen start` there, which is the same); each
counts against its `max_screens`. A screen is never given to another agent afterwards (`oa screen
assign` is refused): start one for it instead.
> Run `oa vault list` to see this project's shared items. You can remove items you added. People can use all items and change sharing. On hosts with the Vault service, the service keeps the database and keys in its own account and logs reads, fills and signatures. Older hosts share the whole project Vault. Use `--password-stdin` to add a password. Read it at the point of use and keep it out of commands, files and messages.
> Never import a release key on a host with a legacy Vault. It cannot keep the key out of SSH. Set up the Vault service first.
> Before sharing a release key, a person reserves it for its role. The Vault refuses SSH signatures with reserved keys, even on connections that listed the key earlier. Sharing a reserved item gives no permission to sign releases. Only the named run can use a signing grant. Use the release's public key fingerprint as PIN. The grant ends when sharing stops, the run ends, the Vault service restarts or a person revokes it. Every signature appears in Activity.
> An agent of another project gets none of this project's Vault. The daemon checks sharing on every read, fill and signature. **Never connect to the Vault service's socket yourself.** The daemon and agents run as one account. The service treats any program that connects as that account as the daemon. No request can read an SSH private key.
> **Who you are:** the daemon knows you by the socket you reach it on (your run's own, which answers only your run's processes), never by what a request says (`OLO_ARMADA_AGENT`, a person's name): what you write on the board is put down to you.
> **Secrets typed into a screen:** Focus the field first. Give `--window ID` from `olo-screen windows` and `--name`, `--role`, or `--match ROLE:TEXT` from the field's label or role. The check requires one visible, enabled, editable match with the keyboard. The compositor checks the same window before it dispatches each character. A refusal exits `3` and gives the confirmed count. A dialog drawn inside the same window can take focus after the field check. History keeps the fill's time, actor, kind and outcome. Screen recordings can still show what the screen drew. An agent fills its own screen from the project Vault. `paste-secret` opens a reference with the host account's `op` for a person. `olo-screen type --stdin` takes plain text.
> **Safe Antigravity switching:** `oa agy login` and the desktop sign-in dialog run `agy` in a private `0700` staging home without Token Pool proxy env vars, and only replace `$HOME/.gemini/antigravity-cli/antigravity-oauth-token` (`0600`, atomic rename) after Google returns a valid token. Cancelling leaves any existing sign-in untouched.

### Host Provisioning & Safe Upgrades
```bash
# Provision the dedicated `olo-agent-armada` account (no sudo for it; it asks sudo for root's
# part, and what is made in the account's home the account makes itself, through no link)
oa daemon setup-host --dry-run
oa daemon setup-host --pubkey "ssh-ed25519 AAAA..."

# Hold daemon SIGURG hot-upgrade during critical runs
oa daemon hold --until <EPOCH_MS> --reason "landing batch 4"
oa daemon unhold
oa status --json
```

## Multi-User Connections (`op://`)
Operators connect from `Olo Agent Armada` (on Olo Desktop or any Linux Wayland x86_64 desktop) by adding a host (`olo-agent-armada@host`), pasting an `op://VAULT/ITEM` SSH key reference (resolved in memory via `op`, never written to disk), and entering their handle and email. The client bootstraps a post-quantum **CNSA 2.0 QUIC** tunnel (ML-DSA-87 SHA-384 pinned) over SSH. Shared team keys record claimed handles; optional per-user keys show as `verified key` in audit logs and in each person's tip in the app, where everyone connected is shown on the agent they have in front of them (and `oa who` gives it to agents).
