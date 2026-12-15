//! The readable copy of the conversation a person hands from one harness to another.

use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;

use olo_armada_proto::CliKind;
use serde_json::Value;

/// A JSONL record can include an entire image. Keep memory bounded even when the
/// transcript is large, and leave any record larger than this in the native copy.
const RECORD_BYTES: usize = 32 << 20;
const CALL_CHARS: usize = 320;
const RESULT_CHARS: usize = 720;
const RESULT_LINES: usize = 4;

pub(super) fn write(cli: CliKind, source: &Path, out: &mut impl Write) -> io::Result<u64> {
    copy(cli, source, out, false)
}

// An account change can leave this as the only record of interrupted
// work. A placeholder for an unreadable row cannot stand in for it.
pub(super) fn account_copy(cli: CliKind, source: &Path, out: &mut impl Write) -> io::Result<u64> {
    copy(cli, source, out, true)
}

fn copy(cli: CliKind, source: &Path, out: &mut impl Write, strict: bool) -> io::Result<u64> {
    use std::io::Read as _;
    use std::os::unix::fs::OpenOptionsExt as _;

    // Avoid a FIFO or device swapped in where the recorder's regular file was.
    // O_NONBLOCK lets the open finish even for a FIFO, before inspecting the fd.
    let file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(source)?;
    let stat = file.metadata()?;
    if !stat.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "the transcript is not a regular file"));
    }
    let mut input = BufReader::new(file.take(stat.len()));
    let mut line = Vec::new();
    let mut number = 0;
    while input.by_ref().take(RECORD_BYTES as u64 + 1).read_until(b'\n', &mut line)? != 0 {
        number += 1;
        if line.len() > RECORD_BYTES {
            if strict { return Err(io::ErrorKind::InvalidData.into()) }
            if line.last() != Some(&b'\n') {
                input.skip_until(b'\n')?;
            }
            writeln!(out, "[Read record {number} in the native transcript. It is too large for this copy.]\n")?;
        } else if !line.iter().all(u8::is_ascii_whitespace) {
            match serde_json::from_slice::<Value>(&line) {
                Ok(record) => write_record(cli, &record, out)?,
                Err(_) if strict => return Err(io::ErrorKind::InvalidData.into()),
                Err(_) => writeln!(out, "[Read record {number} in the native transcript. It could not be decoded.]\n")?,
            }
        }
        line.clear();
    }
    Ok(stat.len())
}

fn write_record(cli: CliKind, record: &Value, out: &mut impl Write) -> io::Result<()> {
    let timestamp = record.get("timestamp").or_else(|| record.get("created_at")).and_then(Value::as_str).unwrap_or("");
    let kind = record.get("type").and_then(Value::as_str);
    match cli {
        CliKind::Claude => {
            let meta = ["isMeta", "isCompactSummary", "isVisibleInTranscriptOnly"].iter().any(|field| record[*field].as_bool() == Some(true));
            if !meta && matches!(kind, Some("user" | "assistant")) {
                write_message(&record["message"], timestamp, out)?;
            }
        }
        CliKind::Codex if kind == Some("response_item") => {
            let payload = &record["payload"];
            match payload["type"].as_str() {
                Some("message") => write_message(payload, timestamp, out)?,
                Some("function_call" | "custom_tool_call") => {
                    let name = payload["name"].as_str().unwrap_or("tool");
                    let arguments = payload.get("arguments").unwrap_or(&payload["input"]);
                    excerpt(out, timestamp, &format!("Tool call · {name}"), arguments, CALL_CHARS, 1)?;
                }
                Some("function_call_output" | "custom_tool_call_output") => {
                    excerpt(out, timestamp, "Tool result", &payload["output"], RESULT_CHARS, RESULT_LINES)?;
                }
                _ => {}
            }
        }
        CliKind::Pi if kind == Some("message") => write_message(&record["message"], timestamp, out)?,
        CliKind::Antigravity => match kind {
            Some("USER_INPUT") => words(out, timestamp, "Person", &record["content"])?,
            Some("PLANNER_RESPONSE") => {
                if let Some(said) = ["modified_response", "response", "content"].iter().find_map(|key| record.get(*key).filter(|value| !value.is_null())) {
                    words(out, timestamp, "Agent", said)?;
                }
                for call in record["tool_calls"].as_array().into_iter().flatten() {
                    let function = call.get("function").unwrap_or(call);
                    let name = function["name"].as_str().unwrap_or("tool");
                    let arguments = function.get("arguments").unwrap_or(&function["input"]);
                    excerpt(out, timestamp, &format!("Tool call · {name}"), arguments, CALL_CHARS, 1)?;
                }
            }
            Some("TOOL_RESULT" | "TOOL_RESPONSE" | "FUNCTION_RESPONSE") => {
                let result = record.get("content").or_else(|| record.get("result")).unwrap_or(&record["output"]);
                excerpt(out, timestamp, "Tool result", result, RESULT_CHARS, RESULT_LINES)?;
            }
            _ => {}
        },
        CliKind::Command | CliKind::Codex | CliKind::Pi => {}
    }
    Ok(())
}

fn write_message(message: &Value, at: &str, out: &mut impl Write) -> io::Result<()> {
    let who = match message["role"].as_str() {
        Some("user") => "Person",
        Some("assistant") => "Agent",
        Some("toolResult") => {
            let name = message["toolName"].as_str().unwrap_or("tool");
            return excerpt(out, at, &format!("Tool result · {name}"), &message["content"], RESULT_CHARS, RESULT_LINES);
        }
        _ => return Ok(()),
    };
    let content = &message["content"];
    if let Some(parts) = content.as_array() {
        for part in parts {
            match part["type"].as_str() {
                Some("text" | "input_text" | "output_text") => words(out, at, who, &part["text"])?,
                Some("tool_use" | "toolCall") => {
                    let name = part["name"].as_str().unwrap_or("tool");
                    let arguments = part.get("input").unwrap_or(&part["arguments"]);
                    excerpt(out, at, &format!("Tool call · {name}"), arguments, CALL_CHARS, 1)?;
                }
                Some("tool_result") => excerpt(out, at, "Tool result", &part["content"], RESULT_CHARS, RESULT_LINES)?,
                _ => {}
            }
        }
    } else {
        words(out, at, who, content)?;
    }
    Ok(())
}

fn words(out: &mut impl Write, at: &str, who: &str, value: &Value) -> io::Result<()> {
    let Some(text) = value.as_str().filter(|text| !text.trim().is_empty()) else { return Ok(()) };
    if who == "Person" && ["<environment_context>", "<local-command-", "<command-", "<system-reminder>"].iter().any(|tag| text.trim_start().starts_with(tag)) {
        return Ok(());
    }
    section(out, at, who, &crate::redact::redact_text(text, false))
}

fn excerpt(out: &mut impl Write, at: &str, label: &str, value: &Value, chars: usize, lines: usize) -> io::Result<()> {
    let text = match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts.iter().filter_map(|part| part["text"].as_str()).collect::<Vec<_>>().join("\n"),
        other => other.to_string(),
    };
    let text = crate::redact::redact_text(&text, false);
    let mut excerpt = String::new();
    let mut kept = text.lines();
    let mut remaining = chars;
    let mut cut = false;
    for line in kept.by_ref().take(lines) {
        if !excerpt.is_empty() {
            excerpt.push('\n');
        }
        let mut next = line.chars();
        for c in next.by_ref().take(remaining) {
            excerpt.push(c);
            remaining -= 1;
        }
        if next.next().is_some() {
            cut = true;
            break;
        }
    }
    if cut || kept.next().is_some() {
        excerpt.push('…');
    }
    section(out, at, label, &excerpt)
}

fn section(out: &mut impl Write, at: &str, label: &str, text: &str) -> io::Result<()> {
    if at.is_empty() {
        writeln!(out, "{label}")
    } else {
        writeln!(out, "{at} · {label}")
    }?;
    writeln!(out, "{text}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_handover_copy_keeps_the_dialogue_and_bounds_tool_excerpts() {
        let dir = crate::engine::tests::short_test_dir("transcript");
        std::fs::create_dir_all(&*dir).unwrap();
        let file = dir.join("fixture.jsonl");
        let cases = [
            (CliKind::Claude, r#"{"type":"user","timestamp":"2026-12-11T10:00:01Z","message":{"role":"user","content":"Review the storefront."}}
{"type":"assistant","message":{"role":"assistant","model":"test-claude","content":[{"type":"thinking","thinking":"private reasoning"},{"type":"tool_use","name":"Read","input":{"file_path":"notes.txt"}}]}}
{"type":"user","message":{"role":"user","content":[{"type":"tool_result","content":"First line\nSecond line\nThird line\nFourth line\nunread tail"}]}}
{"type":"assistant","message":{"role":"assistant","model":"test-claude-next","content":[{"type":"text","text":"The cards are ready.\nPlease review."}]}}"#),
            (CliKind::Codex, r#"{"type":"response_item","timestamp":"2026-12-11T10:00:01Z","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Review the storefront."}]}}
{"type":"turn_context","payload":{"model":"test-codex-before"}}
{"type":"response_item","payload":{"type":"reasoning","summary":[{"text":"private reasoning"}]}}
{"type":"response_item","payload":{"type":"function_call","name":"Read","arguments":"{\"path\":\"notes.txt\"}"}}
{"type":"response_item","payload":{"type":"function_call_output","output":"First line\nSecond line\nThird line\nFourth line\nunread tail"}}
{"type":"turn_context","payload":{"model":"test-codex-next"}}
{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"The cards are ready.\nPlease review."}]}}"#),
            (CliKind::Antigravity, r#"{"type":"USER_INPUT","created_at":"2026-12-11T10:00:01Z","content":"Review the storefront."}
{"type":"PLANNER_RESPONSE","tool_calls":[{"function":{"name":"Read","arguments":{"path":"notes.txt"}}}]}
{"type":"TOOL_RESULT","content":"First line\nSecond line\nThird line\nFourth line\nunread tail"}
{"type":"PLANNER_RESPONSE","content":"The cards are ready.\nPlease review."}"#),
            (CliKind::Pi, r#"{"type":"session","id":"pi-id","cwd":"/dana/website","version":3}
{"type":"message","timestamp":"2026-12-11T10:00:01Z","message":{"role":"user","content":[{"type":"text","text":"Review the storefront."}]}}
{"type":"message","message":{"role":"assistant","content":[{"type":"thinking","thinking":"private reasoning"},{"type":"toolCall","name":"Read","arguments":{"path":"notes.txt"}}]}}
{"type":"message","message":{"role":"toolResult","toolName":"Read","content":[{"type":"text","text":"First line\nSecond line\nThird line\nFourth line\nunread tail"}]}}
{"type":"message","message":{"role":"assistant","model":"test-pi","content":[{"type":"text","text":"The cards are ready.\nPlease review."}]}}"#),
        ];
        for (cli, native) in cases {
            std::fs::write(&file, native).unwrap();
            let mut copy = Vec::new();
            assert_eq!(write(cli, &file, &mut copy).unwrap(), native.len() as u64);
            let copy = String::from_utf8(copy).unwrap();
            let expected = ["2026-12-11T10:00:01Z · Person", "Review the storefront.", "Tool call · Read", "notes.txt", "Tool result", "First line\nSecond line\nThird line\nFourth line…", "The cards are ready.\nPlease review."];
            let mut tail: &str = &copy;
            for words in expected {
                tail = tail.split_once(words).unwrap_or_else(|| panic!("{cli:?}: {words:?} missing or out of order in {copy:?}")).1;
            }
            assert!(!copy.contains("private reasoning") && !copy.contains("unread tail"), "{copy}");
            let model = match cli { CliKind::Claude => Some("test-claude-next"), CliKind::Codex => Some("test-codex-next"), CliKind::Pi => Some("test-pi"), _ => None };
            assert_eq!(crate::harness::reported_model(cli, &file).as_deref(), model);
        }
    }
}
