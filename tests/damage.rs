use std::fs;
use std::path::Path;
use std::process::Command;

use aftercut::check::{Verdict, check};
use aftercut::scan::scan;

fn verdict(dir: &Path, name: &str, data: &[u8]) -> Verdict {
    let p = dir.join(name);
    fs::write(&p, data).unwrap();
    check(&p).unwrap()
}

fn damaged(v: Verdict) -> bool {
    matches!(v, Verdict::Damaged(_))
}

#[test]
fn text_formats() {
    let d = tempfile::tempdir().unwrap();
    let d = d.path();
    assert_eq!(verdict(d, "a.json", b"{\"a\": [1, 2]}"), Verdict::Intact);
    assert_eq!(verdict(d, "b.json", b"{ // note\n \"url\": \"http://x\", \"a\": [1,2,], }"), Verdict::Intact);
    assert!(damaged(verdict(d, "c.json", b"{\"a\": [1, 2")));
    assert!(damaged(verdict(d, "d.json", b"")));
    assert!(matches!(verdict(d, "e.json", b"{a: 1}"), Verdict::Suspect(_)));
    assert!(damaged(verdict(d, "f.jsonl", b"{\"a\":1}\n{\"a\":")));
    assert_eq!(verdict(d, "g.toml", b"a = 1\n"), Verdict::Intact);
    assert!(matches!(verdict(d, "h.txt", b""), Verdict::Suspect(_)));
    assert_eq!(verdict(d, "__init__.py", b""), Verdict::Intact);
    assert_eq!(verdict(d, "i.rs", b"fn main() {}\n"), Verdict::Unknown);
}

#[test]
fn zero_filled() {
    let d = tempfile::tempdir().unwrap();
    let d = d.path();
    assert!(damaged(verdict(d, "a.rs", &[0; 4096])));
    assert!(damaged(verdict(d, "short.conf", &[0; 40])));
    let mut tail = b"fn main() {}\n".to_vec();
    tail.extend([0; 600]);
    assert!(damaged(verdict(d, "b.rs", &tail)));
    tail.extend(b"more");
    assert!(damaged(verdict(d, "c.rs", &tail)));
}

#[test]
fn sqlite_is_checked_without_touching_it() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("x.db");
    let db = rusqlite::Connection::open(&p).unwrap();
    db.execute_batch("create table t(a text); create index i on t(a);").unwrap();
    for n in 0..5000 {
        db.execute("insert into t values(?1)", [format!("row number {n}")]).ok();
        if n == 0 {
            db.execute_batch("begin").unwrap();
        }
    }
    db.execute_batch("commit").unwrap();
    drop(db);
    assert_eq!(check(&p).unwrap(), Verdict::Intact);
    let mut bytes = fs::read(&p).unwrap();
    let half = bytes.len() / 2;
    bytes[half..].fill(0);
    fs::write(&p, &bytes).unwrap();
    assert!(damaged(check(&p).unwrap()));
    assert_eq!(fs::read(&p).unwrap(), bytes);
    assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
}

#[test]
fn archives() {
    use std::io::Write;
    let d = tempfile::tempdir().unwrap();
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    z.start_file("a.txt", zip::write::SimpleFileOptions::default()).unwrap();
    z.write_all(&b"hello world ".repeat(500)).unwrap();
    let mut data = z.finish().unwrap().into_inner();
    assert_eq!(verdict(d.path(), "a.docx", &data), Verdict::Intact);
    data[45] ^= 0xFF;
    assert!(damaged(verdict(d.path(), "b.docx", &data)));
    assert!(damaged(verdict(d.path(), "c.docx", &data[..data.len() / 2])));

    let mut g = flate2::write::GzEncoder::new(Vec::new(), Default::default());
    g.write_all(&b"hello".repeat(100)).unwrap();
    let g = g.finish().unwrap();
    assert_eq!(verdict(d.path(), "a.gz", &g), Verdict::Intact);
    assert!(damaged(verdict(d.path(), "b.gz", &g[..g.len() - 9])));
}

#[test]
fn git_repository() {
    let d = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let ok = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(d.path())
            .output()
            .unwrap();
        assert!(ok.status.success(), "{}", String::from_utf8_lossy(&ok.stderr));
        String::from_utf8(ok.stdout).unwrap().trim().to_string()
    };
    git(&["init", "-q", "-b", "main"]);
    fs::write(d.path().join("a.txt"), "hi").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "x"]);
    let roots = [d.path().to_path_buf()];
    let clean = scan(&roots, 0, i64::MAX, false);
    assert_eq!(clean.damaged(), 0, "{:?}", clean.findings);

    let id = git(&["rev-parse", "HEAD"]);
    let object = d.path().join(".git/objects").join(&id[..2]).join(&id[2..]);
    fs::rename(&object, d.path().join("saved")).unwrap();
    fs::write(&object, "").unwrap();
    fs::write(d.path().join(".git/refs/heads/main"), [0; 41]).unwrap();
    let mut index = fs::read(d.path().join(".git/index")).unwrap();
    index[20] ^= 1;
    fs::write(d.path().join(".git/index"), index).unwrap();
    assert_eq!(scan(&roots, 0, i64::MAX, false).damaged(), 3);
}

#[test]
fn only_files_in_the_window() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("old.json"), "{").unwrap();
    assert_eq!(scan(&[d.path().to_path_buf()], 0, 1000, false).damaged(), 0);
}

#[test]
fn images_go_by_content() {
    let d = tempfile::tempdir().unwrap();
    let d = d.path();
    assert_eq!(verdict(d, "really-a.png", b"\xFF\xD8\xFF\xE0 data \xFF\xD9"), Verdict::Intact);
    assert!(damaged(verdict(d, "cut.png", b"\xFF\xD8\xFF\xE0 data")));
    assert!(damaged(verdict(d, "cut2.png", b"\x89PNG\r\n\x1A\n data")));
    assert!(matches!(verdict(d, "table.idx", &[0; 1024]), Verdict::Suspect(_)));
}

/// The whole program, with a stand-in journal that remembers one power cut.
#[test]
fn end_to_end_with_a_simulated_cut() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let (bin, home) = (d.path().join("bin"), d.path().join("home"));
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&home).unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_micros() as i64;
    let minute = 60_000_000;
    let boots = format!(
        r#"[{{"index":-1,"boot_id":"aa","first_entry":{},"last_entry":{}}},{{"index":0,"boot_id":"bb","first_entry":{},"last_entry":{now}}}]"#,
        now - 90 * minute, now - minute, now + minute
    );
    let fake = bin.join("journalctl");
    fs::write(&fake, format!("#!/bin/sh\ncase \"$*\" in *--list-boots*) echo '{boots}';; *) echo 'wlan0: connected';; esac\n")).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(home.join("settings.json"), "{\"theme\": \"da").unwrap();
    fs::write(home.join("settings.json.bak"), "{\"theme\": \"dark\"}").unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let run = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_aftercut")).args(args).env("PATH", &path).env("HOME", &home).output().unwrap();
    let out = run(&[]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("the JSON stops in the middle"), "{text}");
    assert!(text.contains("settings.json.bak"), "{text}");
    fs::remove_file(home.join("settings.json")).unwrap();
    assert_eq!(run(&[]).status.code(), Some(0));
}
