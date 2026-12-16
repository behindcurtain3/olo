//! What pacman did, from its log (`/var/log/pacman.log`): each
//! transaction, with the command that started it, when it began and
//! ended, whether it completed, and each package it installed, upgraded,
//! downgraded, reinstalled or removed.

/// A transaction pacman made.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Transaction {
    /// Its place in the log (the first is 1).
    pub id: i64,
    /// Unix times.
    pub start: i64,
    pub end: i64,
    /// The command that asked for it ("pacman -Syu"), if the log says.
    pub command: String,
    /// "Ok", "Error" (pacman said it failed), "Started" (no end logged:
    /// stopped, or running now).
    pub status: String,
    pub changes: Vec<Change>,
}

/// A package a transaction changed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Change {
    /// "installed", "upgraded", "downgraded", "reinstalled", "removed".
    pub action: String,
    pub name: String,
    /// The version before (upgraded, downgraded), else "".
    pub from: String,
    /// The version after (or, removed, the version that went).
    pub to: String,
}

/// The transactions in pacman's log text, oldest first.
pub fn read(log: &str) -> Vec<Transaction> {
    let mut out: Vec<Transaction> = Vec::new();
    let mut command = String::new();
    let mut open = false;
    for line in log.lines() {
        let Some((when, rest)) = stamp(line) else { continue };
        // (pacman's command, or OS Updates' own: `[OLO] Running 'olo-updates: update'`.)
        if let Some(c) = rest.strip_prefix("[PACMAN] Running '").or_else(|| rest.strip_prefix("[OLO] Running '")).and_then(|r| r.strip_suffix('\'')) {
            command = c.trim_start_matches("/usr/bin/").to_owned();
            continue;
        }
        let Some(msg) = rest.strip_prefix("[ALPM] ") else { continue };
        match msg {
            "transaction started" => {
                out.push(Transaction { id: out.len() as i64 + 1, start: when, end: when, command: std::mem::take(&mut command), status: "Started".into(), changes: Vec::new() });
                open = true;
            }
            "transaction completed" | "transaction failed" | "transaction interrupted" if open => {
                if let Some(t) = out.last_mut() {
                    t.end = when;
                    t.status = if msg == "transaction completed" { "Ok" } else { "Error" }.into();
                }
                open = false;
            }
            _ if open => {
                let Some((action, what)) = msg.split_once(' ') else { continue };
                if !matches!(action, "installed" | "upgraded" | "downgraded" | "reinstalled" | "removed") {
                    continue;
                }
                // "name (1.0-1)" or "name (1.0-1 -> 1.1-1)".
                let Some((name, versions)) = what.split_once(" (") else { continue };
                let versions = versions.trim_end_matches(')');
                let (from, to) = versions.split_once(" -> ").map_or(("", versions), |(a, b)| (a, b));
                if let Some(t) = out.last_mut() {
                    t.end = when;
                    t.changes.push(Change { action: action.into(), name: name.into(), from: from.into(), to: to.into() });
                }
            }
            _ => {}
        }
    }
    out
}

/// A log line's time (Unix) and the rest: "[2026-12-11T18:01:19+0700] …"
/// (pacman 5.1 on), or "[2018-06-01 12:00] …" (before, local time taken
/// as UTC).
fn stamp(line: &str) -> Option<(i64, &str)> {
    let close = line.find("] ")?;
    let s = line.strip_prefix('[')?.get(..close - 1)?;
    let rest = &line[close + 2..];
    let num = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, mo, d, h, mi) = (num(0, 4)?, num(5, 7)?, num(8, 10)?, num(11, 13)?, num(14, 16)?);
    let sec = num(17, 19).unwrap_or(0);
    // The offset ("+0700"), where there is one.
    let off = s.get(19..).filter(|o| o.len() == 5).and_then(|o| {
        let sign = if o.starts_with('-') { -1 } else { 1 };
        Some(sign * (o[1..3].parse::<i64>().ok()? * 3600 + o[3..5].parse::<i64>().ok()? * 60))
    });
    let days = {
        let y = if mo <= 2 { y - 1 } else { y };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let doy = (153 * (if mo > 2 { mo - 3 } else { mo + 9 }) + 2) / 5 + d - 1;
        era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
    };
    Some((days * 86400 + h * 3600 + mi * 60 + sec - off.unwrap_or(0), rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The History section's list, from pacman's log as it's written:
    /// each transaction with the command before it (pacman's, or OS
    /// Updates' own), its packages and their versions, completed or
    /// failed, and one with no end (stopped) as started; a sync with no
    /// transaction (`pacman -Sy`) and hooks' lines are no transaction.
    #[test]
    fn transactions_from_pacmans_log() {
        let log = "\
[2026-12-11T01:04:01+0700] [PACMAN] Running 'pacman -Sy'
[2026-12-11T01:04:01+0700] [PACMAN] synchronizing package lists
[2026-12-11T01:04:07+0700] [PACMAN] Running 'pacman -S vulkan-swrast'
[2026-12-11T01:04:09+0700] [ALPM] transaction started
[2026-12-11T01:04:09+0700] [ALPM] upgraded vulkan-swrast (3:26.3.1-5 -> 3:26.3.2-1)
[2026-12-11T01:04:09+0700] [ALPM] running 'rebuild-detector.hook'...
[2026-12-11T01:04:10+0700] [ALPM] transaction completed
[2026-12-11T18:01:08+0700] [PACMAN] Running '/usr/bin/pacman -Rns --noconfirm old-thing'
[2026-12-11T18:01:19+0700] [ALPM] transaction started
[2026-12-11T18:01:19+0700] [ALPM] removed old-thing (2.0-1)
[2026-12-11T18:01:20+0700] [ALPM] transaction failed
[2026-12-11T19:00:00+0700] [PACMAN] Running 'pacman -Syu'
[2026-12-11T19:00:05+0700] [ALPM] transaction started
[2026-12-11T19:00:06+0700] [ALPM] installed just (1.59.0-1.1)
[2026-12-16T19:46:14+0700] [OLO] Running 'olo-updates: update'
[2026-12-16T19:46:14+0700] [ALPM] transaction started
[2026-12-16T19:46:14+0700] [ALPM] removed geocode-glib-2 (3.26.4-5.3)
[2026-12-16T19:46:14+0700] [ALPM] installed geocode-glib (3.26.4-6)
[2026-12-16T19:46:14+0700] [ALPM] transaction completed
";
        let t = read(log);
        assert_eq!(t.len(), 4);
        assert_eq!((t[0].id, t[0].command.as_str(), t[0].status.as_str()), (1, "pacman -S vulkan-swrast", "Ok"));
        assert_eq!(t[0].changes, [Change { action: "upgraded".into(), name: "vulkan-swrast".into(), from: "3:26.3.1-5".into(), to: "3:26.3.2-1".into() }]);
        // 01:04:09 at +0700 is 18:04:09 the day before, UTC.
        assert_eq!(t[0].start, 1_796_925_849);
        assert_eq!(t[0].end - t[0].start, 1);
        assert_eq!((t[1].command.as_str(), t[1].status.as_str(), t[1].changes[0].to.as_str()), ("pacman -Rns --noconfirm old-thing", "Error", "2.0-1"));
        assert_eq!((t[2].status.as_str(), t[2].changes.len()), ("Started", 1));
        // OS Updates' own, by what it says it ran.
        assert_eq!((t[3].command.as_str(), t[3].status.as_str(), t[3].changes.len()), ("olo-updates: update", "Ok", 2));
    }
}
