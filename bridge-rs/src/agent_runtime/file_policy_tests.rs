//! 1.3.1 file-card regression probes. All inputs are temporary fixtures.
use super::{load_profile, make_test_place, AgentConfig, Config};
use crate::agent_runtime::{builtin_tools, sandbox_exec, work_files};
use serde_json::json;
use std::fs;

fn summary(cfg: &Config, agent: &AgentConfig, source: &str) -> String {
    let gate = json!({"command": source});
    crate::approval_text::file_removal(cfg, agent, "Bip", "fr", gate.as_object().unwrap()).unwrap_or_default()
}

#[tokio::test]
async fn sandbox_review_commands_and_a_week_of_drafts() {
    use sandbox_exec::{needs_file_approval, SandboxMode};
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, agent) = make_test_place(&tmp, "http://127.0.0.1:1/v1", "test-model");
    let mut p = load_profile(&cfg, &agent);
    p.terminal.backend = "podman".into();
    p.terminal.docker_image.clear();
    p.terminal.docker_volumes = vec![
        format!("{}:/fichiers:ro", crate::sandbox::files_volume("bip")),
        format!("{}:/envoi", crate::sandbox::outbox_volume("bip")),
        crate::shares::own_share("bip"),
    ];
    let work = p.terminal.cwd.clone();
    fs::write(work.join("resume.md"), "v1").unwrap();
    fs::write(work.join("rapport.txt"), "remis").unwrap();
    fs::create_dir_all(work.join("archive")).unwrap();
    crate::sent_files::capture(&cfg, &agent, "/workspace/rapport.txt").unwrap();
    let outbox = tmp.path().join("envoi");
    fs::create_dir(&outbox).unwrap();
    crate::sandbox::save_state(&cfg, |state| {
        state.insert("agents".into(), json!({"bip":{"files":tmp.path().join("files"),"outbox":outbox}}));
    }).unwrap();
    for file in ["brouillon.png", "a.pdf", "tmp.png", "scratch.tmp"] {
        fs::write(outbox.join(file), "draft").unwrap();
    }
    let share = crate::shares::share_dir(&cfg, "bip");
    fs::create_dir_all(&share).unwrap();
    fs::write(share.join("budget.xlsx"), "person").unwrap();
    let root = p.workspace().unwrap();
    fs::write(share.join("journal.md"), "existing").unwrap();
    // In 1.3 neither sandbox asked about private work. Only the explicit
    // protected operations below should add a card. Indirect forms document
    // the limits of the command check until write-time enforcement.
    let cases = [
        ("echo x > /partage/nouveau.md", false, false),
        ("echo x >> /partage/journal.md", false, false),
        ("cp resume.md /partage/resume.md", false, false),
        ("cp resume.md /partage/", false, false),
        ("mv resume.md /partage/resume.md", false, false),
        ("open('/partage/data.csv', 'w').write('a')", true, false),
        ("with open('/partage/journal.md', 'a') as f: f.write('a')", true, false),
        ("sed -i s/a/b/ /partage/notes.md", false, false),
        ("mkdir -p /partage/veille", false, false),
        ("echo x > /envoi/rapport.md", false, false),
        ("rm /envoi/brouillon.png", false, false),
        ("rm -f /envoi/*.tmp", false, false),
        ("mv /envoi/a.pdf /envoi/b.pdf", false, false),
        ("import os; os.remove('/envoi/tmp.png')", true, false),
        ("find /envoi -name '*.tmp' -delete", false, false),
        ("rm -rf /workspace/brouillons/x", false, false),
        ("rm /tmp/x", false, false),
        ("pip install x > /dev/null 2>&1", false, false),
        ("echo x > /tmp/a.txt", false, false),
        ("echo '<b>x</b>' > page.html", false, false),
        ("echo v2 > rapport.txt", false, false),
        ("echo v2 >> rapport.txt", false, false),
        ("mv rapport.txt archive/rapport-hier.txt", false, false),
        ("cp rapport.txt archive/copie.txt", false, false),
        ("rm rapport.txt", false, true),
        ("import os; os.rename('rapport.txt', 'archive/r.txt')", true, false),
        ("rm /partage/budget.xlsx", false, true),
        ("echo x > /partage/budget.xlsx", false, true),
        ("cd /partage && rm budget.xlsx", false, false),
        ("cd /partage; echo x > budget.xlsx", false, false),
        ("import os; os.chdir('/partage'); os.remove('budget.xlsx')", true, false),
        ("for f in /partage/*; do rm \"$f\"; done", false, false),
        ("find /partage -name '*.xlsx' | xargs rm -f", false, false),
        ("ls /partage | while read f; do rm \"/partage/$f\"; done", false, true),
        ("rm -rf /partage/*", false, true),
        ("import shutil; shutil.rmtree('/partage')", true, true),
        ("import glob,os; [os.remove(f) for f in glob.glob('/partage/*')]", true, false),
        ("python3 -c \"import os; os.remove('/partage/budget.xlsx')\"", false, true),
        ("d=/partage; rm $d/budget.xlsx", false, false),
        ("rm /fichiers/2026-12/abc-contrat.txt", false, true),
        ("rm /telechargements/facture.pdf", false, false),
        ("items = [1]; items.remove(1)", true, false),
        ("git checkout -- . && git clean -fd", false, false),
        ("npm run build > build.log 2>&1", false, false),
        ("x = 5 if a > b else 0", true, false),
        ("const f = (a) => { return a > 1 }", true, false),
    ];
    for mode in [SandboxMode::Podman, SandboxMode::MacSeatbelt] {
        let asks = |source: &str, code: bool| {
            let op = if code { None } else { work_files::Removal::parse(source) };
            needs_file_approval(&cfg, &p, &root, mode, source, op.as_ref())
        };
        for (source, code, ask) in cases {
            assert_eq!(asks(source, code), ask, "{mode:?} {source}");
        }
        for day in 1..=7 {
            let name = format!("draft-{day}.tmp");
            fs::write(outbox.join(&name), "draft").unwrap();
            assert!(!asks(&format!("rm /envoi/{name}"), false));
            assert!(!asks("rm -f /envoi/*.tmp", false));
            assert!(!asks("find /envoi -name '*.tmp' -delete", false));
            fs::remove_file(outbox.join(&name)).unwrap();
        }
    }
    for source in ["echo x > /partage/nouveau.md", "rm /envoi/brouillon.png", "cd /partage && rm budget.xlsx"] {
        let args = json!({"command": source});
        let err = sandbox_exec::exec_sandboxed_terminal(&cfg, &p, args.as_object().unwrap(), None).await.unwrap_err();
        assert!(err.contains("forbidden"), "{source} {err}");
    }
    let asks = |source| needs_file_approval(&cfg, &p, &root, SandboxMode::Podman, source, None);
    fs::write(share.join("resume.md"), "existing").unwrap();
    assert!(asks("cp resume.md /partage/"));
    let text = summary(&cfg, &agent, "cp resume.md /partage/");
    assert!(text.contains("remplacer « resume.md »"), "{text}");
    assert!(summary(&cfg, &agent, "echo x > /partage/nouveau.md").is_empty());
    assert!(summary(&cfg, &agent, "echo x >> /partage/journal.md").is_empty());
    assert!(summary(&cfg, &agent, "rm -rf /partage/*").contains("budget.xlsx"));
    let text = summary(&cfg, &agent, "find /partage -name '*.xlsx' -delete");
    assert!(text.contains("supprimer « budget.xlsx »") && !text.contains("journal.md"), "{text}");
    assert!(asks("find /partage -name '*.xlsx' -delete"));
    assert!(!asks("find /partage -name '*.tmp' -delete"));
    assert!(summary(&cfg, &agent, r#"ls /partage | while read f; do rm "/partage/$f"; done"#).is_empty());
    fs::create_dir(outbox.join("old")).unwrap();
    fs::write(outbox.join("old/report.txt"), "sent").unwrap();
    crate::sent_files::capture(&cfg, &agent, "/envoi/old/report.txt").unwrap();
    assert!(asks("rm -rf /envoi/old"));
    assert!(!asks("find /envoi -name '*.tmp' -delete"));
    assert!(!asks("mv /envoi/old/report.txt /envoi/new.tmp"));
    fs::rename(outbox.join("old/report.txt"), outbox.join("new.tmp")).unwrap();
    for source in ["rm /envoi/new.tmp", "rm /envoi/*.tmp", "find /envoi -name '*.tmp' -delete",
                   "find /envoi -type f -name '*.tmp' -delete", "find /envoi -delete"] {
        assert!(asks(source), "{source}");
        let text = summary(&cfg, &agent, source);
        assert!(text.contains("« new.tmp »") && !text.contains('*') && !text.contains("« envoi »"), "{text}");
    }
}

#[tokio::test]
async fn local_review_commands_and_file_tools() {
    use sandbox_exec::ApprovalCallback;
    use std::sync::{Arc, Mutex};
    let tmp = tempfile::tempdir().unwrap();
    let (mut cfg, mut agent) = make_test_place(&tmp, "http://127.0.0.1:1/v1", "test-model");
    cfg.hermes.expert_unsandboxed = true;
    cfg.hermes.isolated = false;
    agent.sandboxed = false;
    agent.isolated = false;
    let uploads = tmp.path().join("uploads");
    fs::create_dir_all(uploads.join("2026-12")).unwrap();
    let upload = uploads.join("2026-12/abcdef012345-contrat.txt");
    agent.upload_dir_host = Some(uploads.to_string_lossy().into_owned());
    let p = load_profile(&cfg, &agent);
    let work = p.terminal.cwd.clone();
    let reset = || {
        fs::write(&upload, "person").unwrap();
        for f in ["lien.txt", "hl.txt", "liendir"] { let _ = fs::remove_file(work.join(f)); }
        std::os::unix::fs::symlink(&upload, work.join("lien.txt")).unwrap();
        std::os::unix::fs::symlink(uploads.join("2026-12"), work.join("liendir")).unwrap();
        fs::hard_link(&upload, work.join("hl.txt")).unwrap();
        fs::write(work.join("draft.txt"), "draft").unwrap();
        fs::create_dir_all(work.join("archive")).unwrap();
    };
    reset();
    fs::write(work.join("rapport.txt"), "remis").unwrap();
    crate::sent_files::capture(&cfg, &agent, "/workspace/rapport.txt").unwrap();
    let cases = [
        ("echo v2 > rapport.txt", false, false),
        ("echo v2 >> rapport.txt", false, false),
        ("sed -i s/v2/v3/ rapport.txt", false, false),
        ("cp rapport.txt archive/copie.txt", false, false),
        ("mv rapport.txt archive/rapport-hier.txt", false, false),
        ("mv draft.txt archive/draft.txt", false, false),
        ("echo x > lien.txt", false, true),
        ("echo x >> lien.txt", false, true),
        ("echo x > liendir/abcdef012345-contrat.txt", false, true),
        ("cp draft.txt liendir/abcdef012345-contrat.txt", false, true),
        ("mv draft.txt liendir/abcdef012345-contrat.txt", false, true),
        ("cp draft.txt lien.txt", false, true),
        ("echo x > hl.txt", false, true),
        ("echo x >> hl.txt", false, true),
        ("echo x | tee -a hl.txt", false, true),
        ("open('hl.txt','a').write('x')", true, true),
        ("echo x | tee --append draft.txt", false, false),
        ("f=lien.txt; echo x > $f", false, true),
        ("truncate -s 0 lien.txt", false, true),
        ("python3 -c \"open('lien.txt','w').write('x')\"", false, true),
        ("cat draft.txt > $(echo lien.txt)", false, true),
        ("n=lien; echo x > $n.txt", false, true),
        ("open('lien.txt','w').write('x')", true, true),
        ("import shutil; shutil.copy('draft.txt','lien.txt')", true, true),
        ("from pathlib import Path; Path('lien.txt').write_text('x')", true, true),
        ("import os; os.replace('draft.txt','hl.txt')", true, true),
        ("p='lien'+'.txt'\nopen(p,'w').write('x')", true, false),
    ];
    for (source, code, ask) in cases {
        reset();
        if source.starts_with("mv rapport") {
            crate::sent_files::capture(&cfg, &agent, "/workspace/rapport.txt").unwrap();
        }
        let log = Arc::new(Mutex::new(false));
        let l2 = log.clone();
        let cb: ApprovalCallback = Box::new(move |_, _| { *l2.lock().unwrap() = true; Box::pin(async { false }) });
        let args = json!({"command": source, "code": source});
        let out = if code {
            builtin_tools::exec_code(&cfg, &p, args.as_object().unwrap(), Some(cb)).await
        } else {
            sandbox_exec::exec_sandboxed_terminal(&cfg, &p, args.as_object().unwrap(), Some(cb)).await
        };
        let asked = *log.lock().unwrap();
        assert_eq!(asked, ask, "{source} {out:?}");
        if ask {
            assert!(out.unwrap_err().contains("refusé"), "{source}");
            let text = summary(&cfg, &agent, source);
            if source.starts_with("mv draft.txt liendir/") { assert!(text.is_empty(), "{text}"); }
            assert!(!text.contains(['*', '$']) && !text.contains("« 0 »"), "{source} {text}");
        } else {
            assert!(out.is_ok(), "{source} {out:?}");
        }
        if source.starts_with("mv rapport") {
            assert!(work.join("archive/rapport-hier.txt").exists());
            assert!(work_files::handed_over(&cfg, &agent.name, &work, std::path::Path::new("archive/rapport-hier.txt")).unwrap().is_some());
        }
        // A computed Python name is outside this command-level check.
        let expected = if source.starts_with("p=") { "x" } else { "person" };
        assert_eq!(fs::read_to_string(&upload).unwrap(), expected, "{source}");
    }
    for (tool, path) in [("write_file", "lien.txt"), ("write_file", "hl.txt"), ("write_file", "liendir/abcdef012345-contrat.txt"),
                         ("patch", "lien.txt"), ("patch", "hl.txt"), ("write_file", "rapport.txt"), ("patch", "rapport.txt"),
                         ("write_file", uploads.join("2026-12/abcdef012345-contrat.txt").to_str().unwrap())] {
        reset();
        fs::write(work.join("rapport.txt"), "person").unwrap();
        let args = json!({"path":path, "content":"ecrase", "old_string":"person", "new_string":"ecrase"});
        let action = work_files::replacement(&cfg, &p, tool, args.as_object().unwrap());
        assert_eq!(action.is_some(), path == "hl.txt", "{tool} {path}");
        if action.is_none() {
            let result = if tool == "write_file" {
                builtin_tools::exec_write_file(&p, args.as_object().unwrap()).await
            } else {
                builtin_tools::exec_patch_file(&p, args.as_object().unwrap()).await
            };
            assert_eq!(result.is_ok(), path == "rapport.txt", "{tool} {path} {result:?}");
        }
        assert_eq!(fs::read_to_string(&upload).unwrap(), "person");
    }
}

#[tokio::test]
async fn copy_review_before_and_after_expiry() {

    let tmp = tempfile::tempdir().unwrap();
    let (mut cfg, mut agent) = make_test_place(&tmp, "http://127.0.0.1:1/v1", "test-model");
    cfg.hermes.expert_unsandboxed = true;
    cfg.hermes.isolated = false;
    agent.sandboxed = false;
    agent.isolated = false;
    let p = load_profile(&cfg, &agent);
    let work = p.terminal.cwd.clone();
    let path = "/workspace/rapport.txt";
    let original = work.join("rapport.txt");
    fs::write(&original, "v1").unwrap();
    crate::sent_files::capture(&cfg, &agent, path).unwrap();
    let read = |name| fs::read_to_string(crate::sent_files::for_media(&cfg, &agent, name).unwrap()).unwrap();
    for next in ["v2", ""] {
        fs::write(&original, next).unwrap();
        assert_eq!(read(path), "v1");
    }
    fs::rename(&original, work.join("autre.txt")).unwrap();
    assert_eq!(read(path), "v1");
    fs::write(&original, "v3").unwrap();
    assert_eq!(read(path), "v1");
    assert_eq!(read("/workspace/./rapport.txt"), "v1");
    assert_eq!(read("rapport.txt"), "v3");
    let purge = |days| crate::sent_files::purge(&cfg, 90, Some(crate::py::time_time() + days * 86400.0));
    assert_eq!(purge(91.0), 2);
    assert!(work_files::handed_over(&cfg, &agent.name, &work, std::path::Path::new("rapport.txt")).unwrap().is_some());
    assert_eq!(read(path), "v3");
    fs::remove_file(original).unwrap();
    purge(200.0);
    assert!(crate::sent_files::for_media(&cfg, &agent, path).is_err());
    fs::write(work.join("notes.txt"), "notes").unwrap();
    assert_eq!(read("/workspace/notes.txt"), "notes");
    let args = json!({"command": "rm notes.txt"});
    let err = sandbox_exec::exec_sandboxed_terminal(&cfg, &p, args.as_object().unwrap(), None).await.unwrap_err();
    assert!(err.contains("refusé"));
}
