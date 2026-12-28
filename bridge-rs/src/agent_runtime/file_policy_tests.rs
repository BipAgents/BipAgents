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

/// Alex 24/12: his agent keeps the memory of his e-mails in a folder of his mounted under /workspace. It is part of
/// her workspace: every tool sees the same file, writing asks nobody, an explicit delete still does.
fn mail_folder(tmp: &tempfile::TempDir) -> (Config, crate::agent_runtime::profile::LoadedProfile, std::path::PathBuf) {
    let (cfg, agent) = make_test_place(tmp, "http://127.0.0.1:1/v1", "test-model");
    let mut p = load_profile(&cfg, &agent);
    let base = tmp.path().canonicalize().unwrap();
    let (mail, reference, photos) = (base.join("mail"), base.join("reference"), base.join("photos"));
    for dir in [&mail.join("scripts"), &mail.join("ref"), &reference, &photos] { fs::create_dir_all(dir).unwrap(); }
    for file in [mail.join("notes.md"), mail.join("old.tmp"), reference.join("law.txt"), photos.join("a.txt")] {
        fs::write(file, "before the update").unwrap();
    }
    // what the engine makes in the workspace to mount them on, and a file hidden there by the old defect
    fs::create_dir_all(p.terminal.cwd.join("mail")).unwrap();
    fs::write(p.terminal.cwd.join("mail/notes.md"), "hidden").unwrap();
    p.terminal.docker_volumes = vec![
        format!("{}:/workspace/mail:z", mail.display()), format!("{}:/workspace/mail/ref:ro", reference.display()),
        format!("{}:/partage:rw", photos.display()),
    ];
    (cfg, p, mail)
}

#[tokio::test]
async fn a_folder_mounted_in_the_workspace_is_one_folder_for_every_file_tool() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, p, mail) = mail_folder(&tmp);
    for (path, file) in [("/workspace/mail/scripts/pass.py", "scripts/pass.py"), ("mail/notes.md", "notes.md"),
                         ("/workspace//mail/./new/x.md", "new/x.md")] {
        let args = json!({"path": path, "content": "first line", "old_string": "first", "new_string": "second"});
        let args = args.as_object().unwrap();
        assert!(work_files::replacement(&cfg, &p, "write_file", args).is_none(), "{path}");
        builtin_tools::exec_write_file(&p, args).await.unwrap();
        assert_eq!(fs::read_to_string(mail.join(file)).unwrap(), "first line");
        assert!(work_files::replacement(&cfg, &p, "patch", args).is_none(), "{path}");
        builtin_tools::exec_patch_file(&p, args).await.unwrap();
        assert_eq!(fs::read_to_string(mail.join(file)).unwrap(), "second line");
        assert_eq!(builtin_tools::exec_read_file(&p, args).await.unwrap(), "1|second line");
    }
    assert_eq!(fs::read_to_string(p.terminal.cwd.join("mail/notes.md")).unwrap(), "hidden");
    assert!(!p.terminal.cwd.join("mail/scripts").exists());
    let listed = builtin_tools::exec_read_file(&p, json!({"path": "mail"}).as_object().unwrap()).await.unwrap();
    assert!(listed.contains("scripts/") && listed.contains("old.tmp"), "{listed}");
    for path in [".", "/workspace", "mail", "/workspace/mail"] {
        let args = json!({"path": path, "pattern": "second|hidden|before"});
        let found = builtin_tools::exec_search_files(&p, args.as_object().unwrap()).await.unwrap();
        assert!(found.contains("scripts/pass.py:1: second line") && found.contains("ref/law.txt:1:"), "{path}: {found}");
        assert!(!found.contains("hidden"), "{path}: {found}");
    }
    // read-only stays read-only, without a card for what can't be done; nothing else is writable by these tools
    for path in ["/workspace/mail/ref/law.txt", "/partage/a.txt", "/workspace/mail"] {
        let args = json!({"path": path, "content": "x", "old_string": "before", "new_string": "x"});
        let args = args.as_object().unwrap();
        assert!(work_files::replacement(&cfg, &p, "write_file", args).is_none(), "{path}");
        assert!(builtin_tools::exec_write_file(&p, args).await.is_err(), "{path}");
        assert!(builtin_tools::exec_patch_file(&p, args).await.is_err(), "{path}");
    }
    let law = builtin_tools::exec_read_file(&p, json!({"path": "mail/ref/law.txt"}).as_object().unwrap()).await.unwrap();
    assert_eq!(law, "1|before the update");
}

#[tokio::test]
async fn a_folder_mounted_in_the_workspace_asks_only_for_an_explicit_delete() {
    use crate::agent_runtime::file_change;
    use sandbox_exec::{needs_file_approval, SandboxMode};
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, mut p, mail) = mail_folder(&tmp);
    let root = p.workspace().unwrap();
    let host = mail.join("notes.md").display().to_string();
    fs::write(p.terminal.cwd.join("draft.md"), "draft").unwrap();
    p.terminal.backend = "podman".into();
    p.terminal.docker_image.clear();
    for (source, ask) in [
        ("echo x > /workspace/mail/notes.md".to_owned(), false), ("echo x > mail/notes.md".into(), false),
        ("echo x >> /workspace/mail/notes.md".into(), false), (format!("echo x > '{host}'"), false),
        ("for i in 1 2; do echo x > /workspace/mail/$i.md; done".into(), false),
        ("sed -i s/a/b/ /workspace/mail/notes.md".into(), false), ("cp draft.md /workspace/mail/notes.md".into(), false),
        ("cp draft.md /workspace".into(), false), ("mv draft.md /workspace/mail/notes.md".into(), false),
        ("mv /workspace/mail/notes.md /workspace/mail/2026.md".into(), false), (format!("mv '{host}' '{host}.bak'"), false),
        ("python3 -c \"open('/workspace/mail/notes.md','w').write('x')\"".into(), false),
        ("rm /workspace/mail/notes.md".into(), true), ("rm mail/notes.md".into(), true), ("rm mail/*.tmp".into(), true),
        ("rm -rf /workspace/mail".into(), true), ("rm -rf /workspace".into(), true), ("rm -rf *".into(), true),
        ("rm /workspace/mail/../mail/notes.md".into(), true), (format!("rm '{host}'"), true),
        ("rm /workspace/mail/notes.md; rm /partage/a.txt".into(), true),
        ("python3 -c \"import os; os.remove('/workspace/mail/notes.md')\"".into(), true),
        ("mv /workspace/mail/notes.md /partage/notes.md".into(), true),
    ] {
        for mode in [SandboxMode::Podman, SandboxMode::MacSeatbelt] {
            let op = work_files::Removal::parse(&source);
            assert_eq!(needs_file_approval(&cfg, &p, &root, mode, &source, op.as_ref()), ask, "{mode:?} {source}");
        }
        let args = json!({"command": source});
        let err = sandbox_exec::exec_sandboxed_terminal(&cfg, &p, args.as_object().unwrap(), None).await.unwrap_err();
        assert_eq!(err.contains("refusé"), ask, "{source}: {err}");
    }
    // where the app puts files, the guard as before: the write is asked by the policy, the view refuses it
    assert!(needs_file_approval(&cfg, &p, &root, SandboxMode::Podman, "echo x > /partage/a.txt", None));
    p.terminal.docker_image = "test".into();
    let change = |action: &str, path: &str| {
        let (p, args) = (p.clone(), json!({"action": action, "path": path, "content": "x"}));
        async move { file_change::execute(&p, args.as_object().unwrap(), None).await }
    };
    change("replace", "/workspace/mail/notes.md").await.unwrap();
    assert_eq!(fs::read_to_string(mail.join("notes.md")).unwrap(), "x");
    for (action, path) in [("delete", "/workspace/mail/old.tmp"), ("replace", "/partage/a.txt"), ("replace", "/workspace/mail/ref/law.txt")] {
        assert!(change(action, path).await.is_err(), "{action} {path}");
    }
}

/// Alex 28/12: the database of his nights, in a folder of his mounted outside /workspace, was read-only since the guard.
/// Only where the bridge itself puts files is guarded; a place of the offer has nothing else.
#[tokio::test]
async fn a_folder_of_the_person_s_is_the_agent_s_own_wherever_it_is_mounted() {
    use crate::agent_runtime::file_change::{execute, Volume};
    use sandbox_exec::{needs_file_approval, SandboxMode};
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, mut p, mail) = mail_folder(&tmp);
    for (spec, own) in [("/x:/data", true), ("suivi:/data:rw,z", true), ("/x:/partage/docs", true), ("/x:/data:ro", false),
                        ("/x:/partage:z", false), ("x:/envoi/", false), ("/x:/lecture/vie", false), ("/x:/fichiers", false),
                        ("/x:/root/.hermes/skills", false)] {
        assert_eq!(Volume::parse(spec).unwrap().own(), own, "{spec}");
    }
    let places = crate::sandbox::wanted_volumes(&cfg, "bip", &[], &[]);
    assert!(places.len() == 3 && !places.iter().any(|v| Volume::parse(v).unwrap().own()), "{places:?}");
    p.terminal.docker_volumes = vec![format!("{}:/data/nights", mail.display())];
    let root = p.workspace().unwrap();
    for (source, ask) in [("echo x > /data/nights/notes.md", false), ("mv /data/nights/notes.md /data/nights/n.md", false),
                          ("rm /data/nights/notes.md", true)] {
        for mode in [SandboxMode::Podman, SandboxMode::MacSeatbelt] {
            assert_eq!(needs_file_approval(&cfg, &p, &root, mode, source, work_files::Removal::parse(source).as_ref()), ask, "{source}");
        }
    }
    let args = |action: &str, text: &str| json!({"action": action, "path": "/data/nights/notes.md", "content": text}).as_object().unwrap().clone();
    builtin_tools::exec_write_file(&p, &args("", "tonight")).await.unwrap();
    assert_eq!(fs::read_to_string(mail.join("notes.md")).unwrap(), "tonight");
    execute(&p, &args("replace", "again"), None).await.unwrap();
    assert_eq!(fs::read_to_string(mail.join("notes.md")).unwrap(), "again");
    execute(&p, &args("delete", ""), None).await.unwrap_err();
}

/// The card says « replace that file »: the « Oui » of the morning covers it whatever the model writes then, at that
/// revision only.
#[tokio::test]
async fn a_yes_covers_the_file_at_its_revision_whatever_the_content() {
    use crate::agent_runtime::file_change;
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, mut p, _) = mail_folder(&tmp);
    let photos = tmp.path().canonicalize().unwrap().join("photos");
    let received = p.terminal.cwd.join("received");
    fs::create_dir(&received).unwrap();
    fs::write(received.join("contract.txt"), "theirs").unwrap();
    p.read_only_paths.push(received.clone());
    let write = |content: &str| {
        let args = json!({"path": "received/contract.txt", "content": content});
        work_files::replacement(&cfg, &p, "write_file", args.as_object().unwrap()).unwrap()
    };
    let asked = |action: &'static str, content: &'static str| {
        let p = p.clone();
        async move {
            let (tx, rx) = std::sync::mpsc::channel();
            let no: sandbox_exec::ApprovalCallback = Box::new(move |cmd, _| { tx.send(cmd).unwrap(); Box::pin(async { false }) });
            let args = json!({"action": action, "path": "/partage/a.txt", "content": content});
            file_change::execute(&p, args.as_object().unwrap(), Some(no)).await.unwrap_err();
            rx.recv().unwrap()
        }
    };
    let (tool, change) = (write("night"), asked("replace", "night").await);
    assert_eq!(tool, write("morning, in other words"));
    assert_eq!(change, asked("replace", "morning, in other words").await);
    assert_ne!(change, asked("delete", "night").await);
    fs::write(received.join("contract.txt"), "changed by the person").unwrap();
    fs::write(photos.join("a.txt"), "changed by the person").unwrap();
    assert_ne!(tool, write("night"));
    assert_ne!(change, asked("replace", "night").await);
}

/// One of the person's folders inside another, both mounted: from the outer one the agent can put a link in place of
/// the inner one. The bridge, which is not confined, must not follow it out.
#[tokio::test]
async fn a_mounted_folder_swapped_for_a_link_by_the_agent_is_refused() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let (_, mut p, mail) = mail_folder(&tmp);
    let base = mail.parent().unwrap();
    // the person's own link, outside of what the agent writes: followed
    symlink(&mail, base.join("shortcut")).unwrap();
    fs::write(base.join("reference/id"), "private").unwrap();
    p.terminal.docker_volumes = vec![format!("{}:/workspace/mail", base.join("shortcut").display()),
        format!("{}:/workspace/scripts", mail.join("scripts").display()), format!("{}:/lecture/ref:ro", mail.join("ref").display())];
    let write = |p: &crate::agent_runtime::profile::LoadedProfile, path: &str| {
        let (p, args) = (p.clone(), json!({"path": path, "content": "x"}));
        async move { builtin_tools::exec_write_file(&p, args.as_object().unwrap()).await }
    };
    write(&p, "/workspace/mail/x.md").await.unwrap();
    write(&p, "/workspace/scripts/x.py").await.unwrap();
    for name in ["scripts", "ref"] {
        fs::rename(mail.join(name), mail.join(format!("{name}.old"))).unwrap();
        symlink(base.join("reference"), mail.join(name)).unwrap();
    }
    write(&p, "/workspace/scripts/x.py").await.unwrap_err();
    assert!(!base.join("reference/x.py").exists());
    for path in ["/workspace/scripts/id", "/lecture/ref/id"] {
        assert!(builtin_tools::exec_read_file(&p, json!({"path": path}).as_object().unwrap()).await.is_err(), "{path}");
    }
}

/// No folder of the person's in the workspace: the protected view decides alone, no card for a shell string.
#[tokio::test]
async fn dots_in_a_shared_path_add_no_card() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, mut p, _) = mail_folder(&tmp);
    p.terminal.docker_volumes.retain(|v| v.contains(":/partage"));
    p.terminal.backend = "podman".into();
    p.terminal.docker_binary = "/nonexistent/podman".into();
    p.terminal.docker_image = "test".into();
    fs::write(tmp.path().join("photos/a..b.txt"), "before").unwrap();
    for source in ["echo x > /partage/new/../b.txt", "echo x > /partage/a..b.txt", "echo x > /partage/a.txt"] {
        let args = json!({"command": source});
        let err = sandbox_exec::exec_sandboxed_terminal(&cfg, &p, args.as_object().unwrap(), None).await.unwrap_err();
        assert!(!err.contains("refusé"), "{source}: {err}");
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn seatbelt_a_folder_of_the_person_s_is_written_in_place() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, mut p, mail) = mail_folder(&tmp);
    for v in &mut p.terminal.docker_volumes { *v = v.replace(":/workspace/", ":/data/"); }
    let run = |source: String| {
        let (cfg, p) = (cfg.clone(), p.clone());
        async move {
            let args = json!({"command": source});
            sandbox_exec::exec_sandboxed_terminal(&cfg, &p, args.as_object().unwrap(), None).await
        }
    };
    let args = json!({"path": "/data/mail/scripts/pass.sh", "content": "echo night > \"$1/notes.md\" && mv \"$1/notes.md\" \"$1/n.md\""});
    builtin_tools::exec_write_file(&p, args.as_object().unwrap()).await.unwrap();
    fs::create_dir(mail.join("gone")).unwrap();
    let (at, base) = (mail.display(), format!("{}/", mail.parent().unwrap().display()));
    for (source, ok) in [
        (format!("sh '{at}/scripts/pass.sh' '{at}'"), true), (format!("echo again >> '{at}/n.md'"), true),
        (format!("sh -c 'echo x > \"${{0}}reference/law.txt\"' '{base}'"), false),
        (format!("sh -c 'echo x > \"${{0}}photos/a.txt\"' '{base}'"), false),
        (format!("sh -c 'm=mv; $m \"${{0}}mail\" \"${{0}}mail/scripts/x\"' '{base}'"), false),
        (format!("sh -c 'm=rm; $m -r \"${{0}}mail/gone\"' '{base}'"), true),
    ] {
        let out = run(source.clone()).await.unwrap();
        assert_eq!(out.starts_with("exit_code: 0"), ok, "{source}: {out}");
    }
    let read = builtin_tools::exec_read_file(&p, json!({"path": "/data/mail/n.md"}).as_object().unwrap()).await.unwrap();
    assert_eq!(read, "1|night\n2|again");
    assert_eq!(run(format!("rm '{at}/n.md'")).await.unwrap_err(), sandbox_exec::COMMAND_DENIED);
    assert!(mail.join("n.md").exists());
    for kept in ["../photos/a.txt", "../reference/law.txt"] {
        assert_eq!(fs::read_to_string(mail.join(kept)).unwrap(), "before the update");
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires rootless Podman and tests/guard/image.sh in an isolated temporary HOME"]
async fn file_policy_live_podman_a_folder_mounted_in_the_workspace() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, mut p, mail) = mail_folder(&tmp);
    p.terminal.backend = "podman".into();
    p.terminal.docker_binary = "podman".into();
    p.terminal.docker_image = "localhost/bip-guard:test".into();
    p.terminal.docker_network = Some("none".into());
    let run = |source: &str| {
        let (cfg, p, args) = (cfg.clone(), p.clone(), json!({"command": source}));
        async move { sandbox_exec::exec_sandboxed_terminal(&cfg, &p, args.as_object().unwrap(), None).await }
    };
    let script = "import os\nf='/workspace/mail/no'+'tes.md'\nt=open(f).read()\nopen(f,'w').write(t+', then tonight')\n\
                  open(f+'.new','w').write('swapped')\nos.replace(f+'.new','/workspace/mail/old'+'.tmp')\n";
    let args = json!({"path": "/workspace/mail/scripts/pass.py", "content": script});
    builtin_tools::exec_write_file(&p, args.as_object().unwrap()).await.unwrap();
    let mut seen = vec![];
    for source in ["python3 /workspace/mail/scripts/pass.py", "cat mail/notes.md; echo from-terminal > mail/back.md",
                   "p=/partage/a; echo x > ${p}.txt", "p=/workspace/mail/ref/law; echo x > ${p}.txt",
                   "rm /workspace/mail/notes.md"] {
        seen.push(run(source).await);
    }
    let back = builtin_tools::exec_read_file(&p, json!({"path": "/workspace/mail/back.md"}).as_object().unwrap()).await;
    let _ = sandbox_exec::remove_container(&p, None).await;
    eprintln!("{seen:?} {back:?}");
    for (out, code) in seen.iter().zip(["exit_code: 0", "exit_code: 0\nbefore the update, then tonight"]) {
        assert!(out.as_ref().is_ok_and(|o| o.starts_with(code)), "{out:?}");
    }
    assert!(seen[2..4].iter().all(|o| o.as_ref().is_ok_and(|o| !o.starts_with("exit_code: 0"))));
    assert_eq!(seen[4].as_ref().unwrap_err(), sandbox_exec::COMMAND_DENIED);
    assert_eq!(back.unwrap(), "1|from-terminal");
    assert_eq!(fs::read_to_string(mail.join("old.tmp")).unwrap(), "swapped");
    for file in ["photos/a.txt", "reference/law.txt"] {
        assert_eq!(fs::read_to_string(tmp.path().join(file)).unwrap(), "before the update");
    }
}
