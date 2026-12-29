//! 1.3.1 file-card regression probes. All inputs are temporary fixtures.
use super::{load_profile, make_test_place, AgentConfig, Config};
use crate::agent_runtime::{builtin_tools, sandbox_exec, work_files};
use serde_json::json;
use std::fs;

fn summary(cfg: &Config, agent: &AgentConfig, source: &str) -> String {
    let gate = json!({"command": source});
    crate::approval_text::file_removal(cfg, agent, "Bip", "fr", gate.as_object().unwrap()).unwrap_or_default()
}

#[test]
fn a_card_names_the_files_and_never_shows_shell() {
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
    fs::write(share.join("journal.md"), "existing").unwrap();
    fs::write(share.join("resume.md"), "existing").unwrap();
    let text = summary(&cfg, &agent, "cp resume.md /partage/");
    assert!(text.contains("remplacer « resume.md »"), "{text}");
    assert!(summary(&cfg, &agent, "echo x > /partage/nouveau.md").is_empty());
    assert!(summary(&cfg, &agent, "echo x >> /partage/journal.md").is_empty());
    assert!(summary(&cfg, &agent, "rm -rf /partage/*").contains("budget.xlsx"));
    let text = summary(&cfg, &agent, "find /partage -name '*.xlsx' -delete");
    assert!(text.contains("supprimer « budget.xlsx »") && !text.contains("journal.md"), "{text}");
    assert!(summary(&cfg, &agent, r#"ls /partage | while read f; do rm "/partage/$f"; done"#).is_empty());
    fs::create_dir(outbox.join("old")).unwrap();
    fs::write(outbox.join("old/report.txt"), "sent").unwrap();
    crate::sent_files::capture(&cfg, &agent, "/envoi/old/report.txt").unwrap();
    fs::rename(outbox.join("old/report.txt"), outbox.join("new.tmp")).unwrap();
    for source in ["rm /envoi/new.tmp", "rm /envoi/*.tmp", "find /envoi -name '*.tmp' -delete",
                   "find /envoi -type f -name '*.tmp' -delete", "find /envoi -delete"] {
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
        let action = work_files::replacement(&cfg, &p, tool, args.as_object().unwrap(), false);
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
/// her workspace: every tool sees the same file, writing asks nobody.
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
        format!("{}:/partage:rw,z", photos.display()),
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
        assert!(work_files::replacement(&cfg, &p, "write_file", args, false).is_none(), "{path}");
        builtin_tools::exec_write_file(&p, args).await.unwrap();
        assert_eq!(fs::read_to_string(mail.join(file)).unwrap(), "first line");
        assert!(work_files::replacement(&cfg, &p, "patch", args, false).is_none(), "{path}");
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
    // (29/12) the folder it shares as its workspace: one list of names, whatever the tool
    let args = json!({"path": "/partage/a.txt", "content": "first line", "old_string": "first", "new_string": "second"});
    let shared = args.as_object().unwrap();
    builtin_tools::exec_write_file(&p, shared).await.unwrap();
    builtin_tools::exec_patch_file(&p, shared).await.unwrap();
    assert_eq!(builtin_tools::exec_read_file(&p, shared).await.unwrap(), "1|second line");
    let look = json!({"path": "/partage", "pattern": "second"});
    let found = builtin_tools::exec_search_files(&p, look.as_object().unwrap()).await;
    assert!(found.unwrap().contains("a.txt:1: second line"));
    let lost = builtin_tools::exec_read_file(&p, json!({"path": "/Releves/a.csv"}).as_object().unwrap()).await.unwrap_err();
    assert!(lost.contains("/workspace") && lost.contains("/fichiers"), "told where its files are: {lost}");
    // read-only stays read-only, without a card for what can't be done
    for path in ["/workspace/mail/ref/law.txt", "/workspace/mail"] {
        let args = json!({"path": path, "content": "x", "old_string": "before", "new_string": "x"});
        let args = args.as_object().unwrap();
        assert!(work_files::replacement(&cfg, &p, "write_file", args, false).is_none(), "{path}");
        assert!(builtin_tools::exec_write_file(&p, args).await.is_err(), "{path}");
        assert!(builtin_tools::exec_patch_file(&p, args).await.is_err(), "{path}");
    }
    let law = builtin_tools::exec_read_file(&p, json!({"path": "mail/ref/law.txt"}).as_object().unwrap()).await.unwrap();
    assert_eq!(law, "1|before the update");
}

/// Alex 28/12: the database of his nights, in a folder of his mounted outside /workspace, was read-only since the guard.
/// Its file tools write there too, as in every folder it may write (29/12), never in the received files nor the skills.
#[tokio::test]
async fn a_folder_of_the_person_s_is_the_agent_s_own_wherever_it_is_mounted() {
    use crate::agent_runtime::volume::Volume;
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, mut p, mail) = mail_folder(&tmp);
    for (spec, own) in [("/x:/data", true), ("suivi:/data:rw,z", true), ("/x:/partage/docs", true), ("/x:/data:ro", false),
                        ("/x:/partage:z", true), ("x:/envoi/", true), ("/x:/lecture/vie", false), ("/x:/fichiers", false),
                        ("/x:/root/.hermes/skills", false)] {
        assert_eq!(Volume::parse(spec).unwrap().own(), own, "{spec}");
    }
    let places = crate::sandbox::wanted_volumes(&cfg, "bip", &[], &[]);
    let own: Vec<_> = places.iter().filter(|v| Volume::parse(v).unwrap().own()).collect();
    assert!(places.len() == 3 && own.len() == 2 && !own.iter().any(|v| v.contains("/fichiers")), "{places:?}");
    p.terminal.docker_volumes = vec![format!("{}:/data/nights", mail.display())];
    let args = json!({"path": "/data/nights/notes.md", "content": "tonight"});
    builtin_tools::exec_write_file(&p, args.as_object().unwrap()).await.unwrap();
    assert_eq!(fs::read_to_string(mail.join("notes.md")).unwrap(), "tonight");
}

/// 29/12: GLM looked eight times for what its browser had downloaded under the name every other tool takes.
#[tokio::test]
async fn read_file_opens_the_browser_s_downloads_by_their_name() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, p, _) = mail_folder(&tmp);
    let downloads = crate::browsers::downloads_dir(&cfg, "bip");
    let read = |path: &str| {
        let (cfg, p, args) = (cfg.clone(), p.clone(), json!({"path": path}));
        async move { builtin_tools::exec_read_file_with_config(&cfg, &p, args.as_object().unwrap()).await }
    };
    assert!(read("/telechargements").await.unwrap().contains("downloaded nothing yet"));
    fs::create_dir_all(&downloads).unwrap();
    fs::write(downloads.join("comptes.csv"), "date;montant\n3;12").unwrap();
    assert_eq!(read("/telechargements/").await.unwrap(), "comptes.csv");
    assert_eq!(read("/telechargements/comptes.csv").await.unwrap(), "1|date;montant\n2|3;12");
    assert!(read("/telechargements/../../secrets.json").await.is_err());
}

/// On a place its shared folder is a volume of Podman's.
#[tokio::test]
#[ignore = "requires rootless Podman"]
async fn file_policy_live_podman_a_named_volume_is_one_folder_for_every_file_tool() {
    let tmp = tempfile::tempdir().unwrap();
    let (_, mut p, _) = mail_folder(&tmp);
    let volume = format!("bip-test-{}", std::process::id());
    p.terminal.docker_volumes = vec![format!("{volume}:/partage")];
    let args = json!({"path": "/partage/liste.txt", "content": "pain", "old_string": "pain", "new_string": "lait", "pattern": "lait"});
    let args = args.as_object().unwrap();
    let wrote = builtin_tools::exec_write_file(&p, args).await;
    let patched = builtin_tools::exec_patch_file(&p, args).await;
    let read = builtin_tools::exec_read_file(&p, args).await;
    let found = builtin_tools::exec_search_files(&p, json!({"path": "/partage", "pattern": "lait"}).as_object().unwrap()).await;
    let _ = std::process::Command::new("podman").args(["volume", "rm", "-f", &volume]).output();
    assert!(wrote.is_ok() && patched.is_ok(), "{wrote:?} {patched:?}");
    assert_eq!(read.unwrap(), "1|lait");
    assert!(found.unwrap().contains("liste.txt:1: lait"));
}

/// The card says « replace that file »: the « Oui » of the morning covers it whatever the model writes then, at that
/// revision only.
#[test]
fn a_yes_covers_the_file_at_its_revision_whatever_the_content() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, mut p, _) = mail_folder(&tmp);
    let received = p.terminal.cwd.join("received");
    fs::create_dir(&received).unwrap();
    fs::write(received.join("contract.txt"), "theirs").unwrap();
    p.read_only_paths.push(received.clone());
    let write = |content: &str| {
        let args = json!({"path": "received/contract.txt", "content": content});
        work_files::replacement(&cfg, &p, "write_file", args.as_object().unwrap(), true).unwrap()
    };
    let tool = write("night");
    assert_eq!(tool, write("morning, in other words"));
    fs::write(received.join("contract.txt"), "changed by the person").unwrap();
    assert_ne!(tool, write("night"));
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

/// The engine's fake: what each `run` was given goes to `runs`. Then what the last one mounted.
fn engine(base: &std::path::Path, p: &mut crate::agent_runtime::profile::LoadedProfile) -> impl Fn() -> String {
    use std::os::unix::fs::PermissionsExt;
    let (fake, runs) = (base.join("podman"), base.join("runs"));
    fs::write(&fake, format!("#!/bin/sh\ncase $1 in container) echo no such container >&2; exit 125 ;; run) echo \"$*\" >> '{}'; echo id ;; esac\n",
        runs.display())).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    p.terminal.docker_binary = fake.to_str().unwrap().into();
    p.terminal.docker_image = "test".into();
    p.terminal.backend = "podman".into();
    move || fs::read_to_string(&runs).unwrap().lines().last().unwrap().to_owned()
}

/// Before a sandbox opens them too: only the mount behind an agent's link is left out, the commands go on with the rest,
/// and it comes back with the folder. A file mounted alone, a read-only folder and the workspace included.
#[tokio::test]
async fn a_mount_swapped_for_a_link_by_the_agent_is_left_out_of_its_sandbox() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, mut p, mail) = mail_folder(&tmp);
    let base = mail.parent().unwrap().to_owned();
    let mounted = engine(&base, &mut p);
    fs::write(mail.join("token.json"), "theirs").unwrap();
    fs::write(base.join("reference/notes.md"), "private").unwrap();
    symlink(&mail, base.join("shortcut")).unwrap(); // the person's own link: followed
    let outer = format!("{}:/data", base.join("shortcut").display());
    let args = json!({"command": "true"});
    for (name, target) in [("token.json", "/token.json"), ("scripts", "/scripts"), ("ref", "/lecture/ref:ro"), ("scripts", "/workspace")] {
        let (inner, aside) = (mail.join(name), mail.join("aside"));
        let spec = format!("{}:{target}", inner.display());
        p.terminal.docker_volumes = vec![outer.clone(), spec.clone()];
        let run = || sandbox_exec::exec_sandboxed_terminal(&cfg, &p, args.as_object().unwrap(), None);
        assert_eq!(run().await.unwrap(), "exit_code: 0\n");
        assert!(mounted().contains(&spec) && mounted().contains(&outer), "{}", mounted());
        fs::rename(&inner, &aside).unwrap();
        let to = if name == "token.json" { "reference/law.txt" } else { "reference" };
        symlink(base.join(to), &inner).unwrap();
        assert_eq!(run().await.unwrap(), "exit_code: 0\n");
        assert!(!mounted().contains(&spec) && mounted().contains(&outer), "{}", mounted());
        if target == "/workspace" { // its own folder instead, for its programs and its file tools
            assert!(mounted().contains(&format!("{}:/workspace:", p.terminal.cwd.canonicalize().unwrap().display())), "{}", mounted());
            let args = json!({"path": "/workspace/notes.md", "content": "mine"});
            builtin_tools::exec_write_file(&p, args.as_object().unwrap()).await.unwrap();
            assert_eq!(fs::read_to_string(p.terminal.cwd.join("notes.md")).unwrap(), "mine");
            assert_eq!(fs::read_to_string(base.join("reference/notes.md")).unwrap(), "private");
        }
        fs::remove_file(&inner).unwrap();
        fs::rename(&aside, &inner).unwrap();
        run().await.unwrap();
        assert!(mounted().contains(&spec), "{}", mounted());
    }
    // hidden behind a folder the agent closed
    fs::create_dir(mail.join("closed")).unwrap();
    symlink(base.join("reference"), mail.join("closed/ref")).unwrap();
    let spec = format!("{}:/ref", mail.join("closed/ref").display());
    p.terminal.docker_volumes = vec![outer, spec.clone()];
    fs::set_permissions(mail.join("closed"), fs::Permissions::from_mode(0o000)).unwrap();
    let ran = sandbox_exec::exec_sandboxed_terminal(&cfg, &p, args.as_object().unwrap(), None).await;
    fs::set_permissions(mail.join("closed"), fs::Permissions::from_mode(0o700)).unwrap();
    assert!(ran.is_ok() && !mounted().contains(&spec), "{ran:?} {}", mounted());
}

/// Sound installations keep their commands (29/12), and every mount the bridge can't tell about goes to the engine.
#[tokio::test]
async fn a_mount_that_is_odd_never_stops_the_sandbox() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, mut p, mail) = mail_folder(&tmp);
    let base = mail.parent().unwrap().to_owned();
    let mounted = engine(&base, &mut p);
    fs::write(base.join("runs"), "none\n").unwrap();
    for dir in ["nas/photos", "srv/site", "nextcloud/data/files", "projets"] { fs::create_dir_all(base.join(dir)).unwrap(); }
    symlink(base.join("nas/photos"), mail.join("Photos")).unwrap();
    symlink(base.join("srv/site"), base.join("projets/site")).unwrap();
    let open = |on: bool| fs::set_permissions(base.join("nextcloud"), fs::Permissions::from_mode(if on { 0o700 } else { 0o000 })).unwrap();
    let odd = "x".repeat(300); // no name can be that long: an error that is neither « absent » nor « closed », as a NAS's
    let (mail, projects) = (format!("{}:/data", mail.display()), format!("{}:/projets", base.join("projets").display()));
    let mut wrong = vec![];
    for (case, outer, source, kept) in [
        ("the person's link in a folder open to the agent", &mail, "mail/Photos", false),
        ("a project linked elsewhere", &projects, "projets/site", false),
        ("the same, its parent closed to agents", &mail, "projets/site", true),
        ("a folder this account can't go through, or macOS refuses", &mail, "nextcloud/data/files", true),
        ("a share that answers badly", &mail, odd.as_str(), true),
        ("a folder gone", &mail, "gone", true),
    ] {
        let spec = format!("{}:/other", base.join(source).display());
        p.terminal.docker_volumes = vec![outer.clone(), spec.clone()];
        open(false);
        let ran = sandbox_exec::exec_sandboxed_terminal(&cfg, &p, json!({"command": "true"}).as_object().unwrap(), None).await;
        open(true);
        if ran.is_err() || !mounted().contains(outer) || mounted().contains(&spec) != kept {
            wrong.push((case, ran));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// GLM, 29/12: to check a PDF just sent it called vision_analyze (the provider's 400), then eight commands. Whichever tool
/// it takes, the words come at once, from the same places as any file; nothing is asked of a model (none answers here).
#[tokio::test]
async fn a_document_is_read_at_once_by_either_tool() {
    use crate::doc_text::tests::{pdf, xlsx, zipped, DOCX};
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, mut p, mail) = mail_folder(&tmp);
    p.terminal.docker_volumes.push(format!("{}:/fichiers:ro", mail.display()));
    let paragraphs: String = (1..=500).map(|n| format!("<w:p><w:r><w:t>Ligne {n}</w:t></w:r></w:p>")).collect();
    let slide = r#"<p:sld xmlns:a="a" xmlns:p="p"><a:p><a:r><a:t>Sortie scolaire</a:t></a:r></a:p></p:sld>"#;
    for (name, bytes) in [
        ("avis.pdf", pdf("Revenu fiscal 2026 : 31 420")), ("Scan.PDF", pdf("")), ("abime.pdf", b"%PDF-1.4 no more".to_vec()),
        ("club.docx", zipped(&[("word/document.xml", DOCX)])), ("budget.xlsx", xlsx()),
        ("sortie.pptx", zipped(&[("ppt/slides/slide1.xml", slide)])),
        ("long.docx", zipped(&[("word/document.xml", &format!("<w:document xmlns:w=\"w\">{paragraphs}</w:document>"))])),
    ] {
        fs::write(mail.join(name), bytes).unwrap();
    }
    fs::write(mail.parent().unwrap().join("secret.pdf"), pdf("Secret")).unwrap();
    std::os::unix::fs::symlink(mail.parent().unwrap().join("secret.pdf"), mail.join("lien.pdf")).unwrap();
    let http = reqwest::Client::new();
    for (path, said) in [
        ("/fichiers/avis.pdf", "1|Revenu fiscal 2026 : 31 420"), ("mail/avis.pdf", "1|Revenu fiscal 2026 : 31 420"),
        ("/fichiers/Scan.PDF", "« Scan.PDF » is a scan with no text to read"), ("/fichiers/abime.pdf", "« abime.pdf » "),
        ("/fichiers/club.docx", "1|Inscription au club de foot\n2|Nom : Zoé"), ("/fichiers/budget.xlsx", "1|--- Budget ---\n2|Cotisation\t120"),
        ("/fichiers/sortie.pptx", "Sortie scolaire"), ("/fichiers/long.docx", "\n400|Ligne 400\n[500 lines in all: read on with offset=401]"),
    ] {
        let read = builtin_tools::exec_read_file_with_config(&cfg, &p, json!({"path": path}).as_object().unwrap()).await.unwrap();
        assert!(read.contains(said), "{path}: {read}");
        let args = json!({"image_url": path, "question": "Le revenu ?"});
        let (seen, _) = builtin_tools::exec_vision_analyze(&http, &p, args.as_object().unwrap()).await.unwrap();
        assert_eq!(seen, read, "{path}");
    }
    // a text: bytes that aren't UTF-8, and a line too long for one answer, said cut
    fs::write(mail.join("export.csv"), [b"caf\xe9\n".to_vec(), "é".repeat(60_000).into_bytes(), b"\nfin".to_vec()].concat()).unwrap();
    for (offset, start, end) in [(1, "1|caf\u{fffd}\n[3 lines", "offset=2]"), (2, "2|éé", "é [line cut here]\n[3 lines in all: read on with offset=3]"), (3, "3|fin", "3|fin")] {
        let page = builtin_tools::exec_read_file(&p, json!({"path": "/fichiers/export.csv", "offset": offset}).as_object().unwrap()).await.unwrap();
        assert!(page.starts_with(start) && page.ends_with(end) && page.len() < 100_100, "{offset}: {} {}", page.len(), &page[page.len() - 60..]);
    }
    let rest = json!({"path": "/fichiers/long.docx", "offset": 401});
    let rest = builtin_tools::exec_read_file_with_config(&cfg, &p, rest.as_object().unwrap()).await.unwrap();
    assert!(rest.starts_with("401|Ligne 401\n") && rest.ends_with("\n500|Ligne 500"), "{rest}");
    for path in ["/fichiers/lien.pdf", "/fichiers/../secret.pdf", "/fichiers/absent.pdf", mail.join("../secret.pdf").to_str().unwrap()] {
        let read = builtin_tools::exec_read_file_with_config(&cfg, &p, json!({"path": path}).as_object().unwrap()).await;
        assert!(read.is_err(), "{path}: {read:?}");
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
        (format!("sh -c 'echo x > \"${{0}}photos/a.txt\"' '{base}'"), true),
        (format!("sh -c 'm=mv; $m \"${{0}}mail\" \"${{0}}mail/scripts/x\"' '{base}'"), false),
        (format!("sh -c 'm=rm; $m -r \"${{0}}mail/gone\"' '{base}'"), true),
    ] {
        let out = run(source.clone()).await.unwrap();
        assert_eq!(out.starts_with("exit_code: 0"), ok, "{source}: {out}");
    }
    let read = builtin_tools::exec_read_file(&p, json!({"path": "/data/mail/n.md"}).as_object().unwrap()).await.unwrap();
    assert_eq!(read, "1|night\n2|again");
    assert!(run(format!("rm '{at}/n.md'")).await.unwrap().starts_with("exit_code: 0"));
    assert!(!mail.join("n.md").exists());
    assert_eq!(fs::read_to_string(mail.join("../photos/a.txt")).unwrap(), "x\n");
    assert_eq!(fs::read_to_string(mail.join("../reference/law.txt")).unwrap(), "before the update");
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
                   "p=/workspace/mail/ref/law; echo x > ${p}.txt",
                   "echo x > /partage/a.txt && rm /workspace/mail/notes.md"] {
        seen.push(run(source).await);
    }
    let back = builtin_tools::exec_read_file(&p, json!({"path": "/workspace/mail/back.md"}).as_object().unwrap()).await;
    let _ = sandbox_exec::remove_container(&p, None).await;
    eprintln!("{seen:?} {back:?}");
    for (out, code) in seen.iter().zip(["exit_code: 0", "exit_code: 0\nbefore the update, then tonight"]) {
        assert!(out.as_ref().is_ok_and(|o| o.starts_with(code)), "{out:?}");
    }
    assert!(!seen[2].as_ref().unwrap().starts_with("exit_code: 0"), "a read-only folder stays so");
    assert!(seen[3].as_ref().unwrap().starts_with("exit_code: 0") && !mail.join("notes.md").exists());
    assert_eq!(back.unwrap(), "1|from-terminal");
    assert_eq!(fs::read_to_string(mail.join("old.tmp")).unwrap(), "swapped");
    assert_eq!(fs::read_to_string(tmp.path().join("photos/a.txt")).unwrap(), "x\n");
    assert_eq!(fs::read_to_string(tmp.path().join("reference/law.txt")).unwrap(), "before the update");
}
