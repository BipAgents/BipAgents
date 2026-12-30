//! What is cut, skipped, empty or uncertain says so in the answer itself: the agent knows it does not have everything.
use super::*;
use super::builtin_tools::{exec_patch_file, exec_search_files, exec_write_file, extract_pages};

fn args(value: Value) -> serde_json::Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// An agent whose commands run on this machine, its workspace.
fn at_home(tmp: &tempfile::TempDir) -> (Config, profile::LoadedProfile) {
    let (mut cfg, mut agent) = make_test_place(tmp, "http://127.0.0.1:1/v1", "test-model");
    cfg.hermes.expert_unsandboxed = true;
    cfg.hermes.isolated = false;
    (agent.sandboxed, agent.isolated) = (false, false);
    let mut p = load_profile(&cfg, &agent);
    p.terminal.backend = "local".into();
    (cfg, p)
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_long_or_stopped_command_says_what_is_missing_and_keeps_its_end() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, p) = at_home(&tmp);
    let run = |command: &str, timeout: u64| {
        let call = args(json!({"command": command, "timeout": timeout}));
        let (cfg, p) = (&cfg, &p);
        async move { super::sandbox_exec::exec_sandboxed_terminal(cfg, p, &call, None).await }
    };
    // (the second one is over what is kept while it runs too)
    for (count, total) in [(5_000, 23_893), (200_000, 1_288_895)] {
        let said = run(&format!("seq 1 {count}; echo 'disque plein' >&2; exit 3"), 60).await.unwrap();
        assert!(said.starts_with("exit_code: 3\n1\n2\n"), "{}", &said[..40]);
        assert!(said.trim_end().ends_with(&format!("{count}\n\ndisque plein")), "{}", &said[said.len() - 60..]);
        // the numbers, their line ends, the error under them
        let cut = total + 1 + "disque plein\n".len() - 16_000;
        assert!(said.contains(&format!("\n[{cut} characters cut here]\n")), "{cut}: {}", &said[8_000..8_100]);
        assert!(said.chars().count() < 16_100);
    }
    let short = run("echo a; echo b >&2", 60).await.unwrap();
    assert_eq!(short, "exit_code: 0\na\n\nb\n");

    let stopped = run("echo 'mail 1 parti'; echo 'lent' >&2; sleep 20", 1).await.unwrap_err();
    assert!(stopped.starts_with("command timed out after 1s. Part of it may be done already"), "{stopped}");
    assert!(stopped.contains("mail 1 parti") && stopped.contains("lent"), "{stopped}");
}

#[tokio::test]
async fn a_page_without_text_or_left_aside_is_not_a_page_read() {
    let urls = ["vide", "longue", "bonne", "de trop"].map(String::from).to_vec();
    let pages = extract_pages(urls, |url| async move {
        let body = match url.as_str() {
            "vide" => "<html><head><script>draw()</script></head><body><div id=app></div></body></html>".to_owned(),
            "longue" => format!("<p>{}</p>", "é".repeat(20_000)),
            _ => "<b>Bonjour</b>".to_owned(),
        };
        Ok((200, url, body))
    }).await;
    assert!(pages[0]["text"].is_null() && pages[0]["error"].as_str().unwrap().starts_with("not read"), "{}", pages[0]);
    assert!(pages[1]["text"].as_str().unwrap().ends_with("é\n[4000 characters cut here]\n"));
    assert_eq!(pages[2], json!({"url": "bonne", "status": 200, "text": "Bonjour"}));
    assert_eq!((&pages[3]["url"], pages[3]["error"].is_string()), (&json!("de trop"), true));
}

#[tokio::test]
async fn an_edit_changes_the_place_meant_and_keeps_the_file_s_rights() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let (_, p) = at_home(&tmp);
    let file = p.terminal.cwd.join("go.sh");
    let text = "echo un\nport=80\necho deux\nport=80\n";
    std::fs::write(&file, text).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o750)).unwrap();
    let rights = || std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
    let edit = |old: &str| args(json!({"path": "go.sh", "old_string": old, "new_string": "port=8080"}));
    let refused = exec_patch_file(&p, &edit("port=80")).await;
    assert!(refused.as_ref().is_err_and(|e| e.contains("2 times")), "{refused:?}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    exec_patch_file(&p, &edit("deux\nport=80")).await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "echo un\nport=80\necho port=8080\n");
    assert_eq!(rights(), 0o750);
    exec_write_file(&p, &args(json!({"path": "go.sh", "content": "echo trois\n"}))).await.unwrap();
    assert_eq!(rights(), 0o750);
    exec_write_file(&p, &args(json!({"path": "neuf.txt", "content": "x"}))).await.unwrap();
    assert_eq!(std::fs::metadata(p.terminal.cwd.join("neuf.txt")).unwrap().permissions().mode() & 0o777, 0o644);
}

#[tokio::test]
async fn a_search_shows_what_it_found_and_says_what_it_skipped() {
    let tmp = tempfile::tempdir().unwrap();
    let (_, p) = at_home(&tmp);
    let work = &p.terminal.cwd;
    let find = |pattern: &str| {
        let call = args(json!({"pattern": pattern}));
        let p = &p;
        async move { exec_search_files(p, &call).await.unwrap() }
    };
    std::fs::write(work.join("a.json"), format!("{}\"iban\":\"FR76\"{}", "é".repeat(5_000), "x".repeat(5_000))).unwrap();
    let said = find("iban").await;
    assert!(said.starts_with("a.json:1: …é") && said.contains("\"iban\":\"FR76\"xxx") && !said.contains('['), "{said}");
    assert_eq!(find("absent").await, "No matches found.");

    std::fs::write(work.join("export.csv"), "iban\n".repeat(300_000)).unwrap();
    std::fs::create_dir(work.join("photos")).unwrap();
    for n in 0..1_001 {
        std::fs::write(work.join(format!("photos/{n}.txt")), "").unwrap();
    }
    let said = find("absent").await;
    assert_eq!(said, "No matches found.\n[Not searched, too big (2): export.csv, photos/ after its first 1000 names]");
    std::fs::write(work.join("liste.txt"), "iban\n".repeat(200)).unwrap();
    assert!(find("iban").await.contains("[Stopped at 100 lines: there may be more.]"));
}
