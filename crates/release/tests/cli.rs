//! End-to-end tests of the `olo-release` CLI against a local HTTP server
//! through `OLO_RELEASES` (never touches GitHub).

#[path = "../../../tools/dev/test_dir.rs"]
mod test_dir;

use std::{
    io::{Read as _, Write as _},
    path::Path,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};

fn serve(answer: impl Fn(&str) -> Option<(String, Vec<u8>)> + Send + 'static) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut req = Vec::new();
            let mut buf = [0u8; 4096];
            while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => req.extend_from_slice(&buf[..n]),
                }
            }
            let line = String::from_utf8_lossy(&req).lines().next().unwrap_or_default().to_owned();
            let path = line.split_whitespace().nth(1).unwrap_or("/").to_owned();
            let (status, kind, body) = match answer(&path) {
                Some((kind, body)) => ("200 OK", kind, body),
                None => ("404 Not Found", "text/plain".to_owned(), b"no".to_vec()),
            };
            let head = format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
    at
}

#[test]
fn olo_release_cli_follows_repo_flag_and_records_fork_install() {
    let scratch = test_dir::new("release-cli-");
    let dir = scratch.path();

    let main_name = format!("olo-2026.12.10-deadbeef-{}.tar.zst", olo_release::arch());
    let sums_name = format!("{main_name}.sha256");
    let src = dir.join("src/olo");
    std::fs::create_dir_all(src.join("bin")).unwrap();
    std::fs::write(src.join("bin/olo-session"), "#!/bin/sh\n# fork\n").unwrap();
    std::fs::write(src.join("VERSION"), "2026.12.10-deadbeef\n").unwrap();

    let dl = dir.join("dl");
    std::fs::create_dir_all(&dl).unwrap();
    let archive_path = dl.join(&main_name);
    {
        let out = zstd::stream::write::Encoder::new(std::fs::File::create(&archive_path).unwrap(), 1).unwrap().auto_finish();
        let mut tar = tar::Builder::new(out);
        tar.append_dir_all("olo", &src).unwrap();
        tar.finish().unwrap();
    }
    let archive_hash = olo_release::sha256_of(&archive_path).unwrap();
    let archive_size = std::fs::metadata(&archive_path).unwrap().len();
    let sums_text = format!("{archive_hash}  {main_name}\n");
    std::fs::write(dl.join(&sums_name), &sums_text).unwrap();

    let hits = Arc::new(AtomicUsize::new(0));
    let hits_in = hits.clone();
    let at = Arc::new(OnceLock::<String>::new());
    let at_in = at.clone();
    let (mn, sn, dl_in) = (main_name.clone(), sums_name.clone(), dl.clone());
    let base = serve(move |path| {
        hits_in.fetch_add(1, Ordering::Relaxed);
        let root = at_in.get().cloned().unwrap_or_default();
        let asset = |name: &str, size: u64| serde_json::json!({ "name": name, "size": size, "browser_download_url": format!("{root}/dl/{name}") });
        match path {
            "/repos/benmyles/olo/releases/latest" => {
                let v = serde_json::json!({
                    "tag_name": "v2026.12.09",
                    "name": "Olo 2026.12.09",
                    "body": "Official summary sentence.\n\n## What's new\n- Official",
                    "published_at": "2026-12-09T10:00:00Z",
                    "assets": [asset(&mn, archive_size), asset(&sn, 80)]
                });
                Some(("application/json".into(), v.to_string().into_bytes()))
            }
            "/repos/dana/olo/releases/latest" | "/repos/dana/olo/releases/tags/v2026.12.10" => {
                let v = serde_json::json!({
                    "tag_name": "v2026.12.10",
                    "name": "Olo 2026.12.10 (dana)",
                    "body": "Fork summary with custom patches.\n\n## What's new\n- Fork",
                    "published_at": "2026-12-10T12:00:00Z",
                    "assets": [asset(&mn, archive_size), asset(&sn, 80)]
                });
                Some(("application/json".into(), v.to_string().into_bytes()))
            }
            "/repos/dana/olo/releases?per_page=30" => {
                let v = serde_json::json!([{
                    "tag_name": "v2026.12.10",
                    "name": "Olo 2026.12.10 (dana)",
                    "body": "Fork summary with custom patches.\n\n## What's new\n- Fork",
                    "published_at": "2026-12-10T12:00:00Z",
                    "draft": false,
                    "prerelease": false,
                    "assets": [asset(&mn, archive_size), asset(&sn, 80)]
                }]);
                Some(("application/json".into(), v.to_string().into_bytes()))
            }
            p if p.starts_with("/dl/") => {
                let name = p.strip_prefix("/dl/")?;
                Some(("application/octet-stream".into(), std::fs::read(dl_in.join(name)).ok()?))
            }
            _ => None,
        }
    });
    at.set(base.clone()).unwrap();

    let bin = env!("CARGO_BIN_EXE_olo-release");
    let prefix = dir.join("prefix");
    let cache = dir.join("cache");
    std::fs::create_dir_all(&prefix).unwrap();
    let template = format!("{base}/repos/{{repo}}");

    let run =
        |args: &[&str]| std::process::Command::new(bin).args(args).env("OLO_RELEASES", &template).env("XDG_CACHE_HOME", &cache).env("OLO_UPDATE_SETTINGS", dir.join("updates.json")).output().unwrap();

    // Official latest (no --repo).
    let out = run(&["latest", "--prefix", prefix.to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    let official: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(official["repo"], "benmyles/olo");
    assert_eq!(official["summary"], "Official summary sentence.");

    // Fork latest (--repo dana/olo).
    let out = run(&["latest", "--prefix", prefix.to_str().unwrap(), "--repo", "dana/olo"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    let fork: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(fork["repo"], "dana/olo");
    assert_eq!(fork["title"], "Olo 2026.12.10 (dana)");
    assert_eq!(fork["summary"], "Fork summary with custom patches.");

    // Fork list carries summary.
    let out = run(&["list", "--prefix", prefix.to_str().unwrap(), "--repo", "dana/olo"]);
    assert!(out.status.success());
    let listed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(listed["releases"][0]["summary"], "Fork summary with custom patches.");

    // Non-GitHub repo is refused without contacting any server.
    let before = hits.load(Ordering::Relaxed);
    let out = run(&["latest", "--prefix", prefix.to_str().unwrap(), "--repo", "https://evil.example/dana/olo"]);
    assert!(!out.status.success());
    assert_eq!(hits.load(Ordering::Relaxed), before, "non-GitHub address must never be asked");

    // Installing from the fork records its repository in share/olo/release.json.
    let out = run(&["install", "--prefix", prefix.to_str().unwrap(), "--repo", "dana/olo"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    let installed = olo_release::installed_in(&prefix);
    assert_eq!(installed.version.as_deref(), Some("2026.12.10-deadbeef"));
    assert_eq!(installed.repo.as_deref(), Some("dana/olo"));
    assert!(Path::new(&prefix).join("bin/olo-session").is_file());

    let list = run(&["list", "--prefix", prefix.to_str().unwrap()]);
    assert!(list.status.success());
    let values: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(values["releases"][0]["installed"], true);

    // A replacement behind a previously approved tag must not install.
    let receipt = prefix.join("share/olo/release.json");
    let original = std::fs::read(&receipt).unwrap();
    let out = run(&["install", "--prefix", prefix.to_str().unwrap(), "--repo", "dana/olo", "--tag", "v2026.12.10", "--expect-version", "2026.12.10-deadbeef", "--expect-checksum", "changed"]);
    assert!(!out.status.success());
    assert_eq!(std::fs::read(&receipt).unwrap(), original);

    let before = hits.load(Ordering::Relaxed);
    let settings = dir.join("updates.json");
    let path = prefix.join("bin");
    use olo_protocol::updates::{Source, sources};
    sources(&path, true).resolve(&path, &settings, true).remember(&path, &settings, Source::Folder(dir.join("Local build"))).unwrap();
    for action in ["list", "latest"] {
        assert!(!run(&[action, "--prefix", prefix.to_str().unwrap()]).status.success());
        assert!(!run(&[action, "--prefix", prefix.to_str().unwrap(), "--repo", "dana/olo"]).status.success());
    }
    assert_eq!(hits.load(Ordering::Relaxed), before);
    assert!(run(&["latest", "--prefix", prefix.to_str().unwrap(), "--repo", "dana/olo", "--check-source"]).status.success());
}
