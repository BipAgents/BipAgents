//! Hermes' bundled skills that connect Google, Microsoft or a mailbox their own way, off in every Hermes profile this
//! bridge manages (8/12, for the 1.2.1). Asked « connecte mon Gmail » on a lab place, the agent followed Hermes'
//! `google-workspace` skill and proposed a Google Cloud project with an OAuth client of its own: past the app's mail
//! and calendar connectors (approvals, passwords kept by the bridge, our Google « Limited Use » answer). Turned off by
//! name in `skills.disabled` (Hermes v0.23.1 agent/skill_utils.py `get_disabled_skill_names`: out of the prompt's
//! skill index, the tool search and `skills_list`, refused by `skill_view`, routines included; read again when the
//! config changes):
//!
//! - `google-workspace`: Gmail, Calendar, Drive, Docs, Sheets through an OAuth client the person makes in Google Cloud
//!   Console (`google_client_secret.json`, its `setup.py`), the tokens in the profile.
//! - `teams-meeting-pipeline`: Teams through a Microsoft Graph app registration of its own (tenant, client id and
//!   secret); offered in routines (`session_platforms: [teams, cron]`).
//! - `himalaya`: a mail client the agent installs (`curl | sh`) and logs in to the mailbox itself, with a password or
//!   an OAuth2 client in its own config file: past « Mails » (drafts only, the password kept by the bridge).
//!
//! Left on: the skills that only name them (`email-inbox-triage`, `weekly-review-planning`, `meeting-action-items`
//! go through « the relevant connector »), those of other services (`xurl`, `github`), and `hermes-agent` (Hermes
//! never turns it off). The optional skills are not installed. The agent is pointed to the app (souls.rs
//! `PAYMENTS_RULE`).
//!
//! Written with Nous' services off (no_nous.rs `with_managed_off`), in the same files: never in a Hermes the person
//! brought, nor in an agent's profile set up by hand.

use crate::agents_admin::pyyaml::{self, Yaml};

/// The skills turned off, by their declared name.
pub const OFF: [&str; 3] = ["google-workspace", "himalaya", "teams-meeting-pipeline"];

/// `data` with [`OFF`] in `skills.disabled`, the names already there kept (a list `hermes config set` wrote as text
/// too, read as Hermes reads it: `parse_config_string_list`).
pub fn with_skills_off(data: &mut Yaml) {
    let Some(skills) = data.section("skills") else { return };
    let mut names = match skills.get("disabled") {
        Some(Yaml::Seq(items)) => items.clone(),
        Some(Yaml::Str(text)) if text.trim().starts_with('[') => match pyyaml::load(text.trim()) {
            Ok(Yaml::Seq(items)) => items,
            _ => vec![Yaml::str(text.as_str())],
        },
        Some(Yaml::Str(text)) if !text.trim().is_empty() => vec![Yaml::str(text.trim())],
        _ => Vec::new(),
    };
    for name in OFF {
        if !names.iter().any(|n| n.as_str().map(str::trim) == Some(name)) {
            names.push(Yaml::str(name));
        }
    }
    if skills.get("disabled") != Some(&Yaml::Seq(names.clone())) {
        skills.insert("disabled", Yaml::Seq(names));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disabled(text: &str) -> serde_json::Value {
        let mut data = pyyaml::load(text).unwrap();
        with_skills_off(&mut data);
        let again = data.clone();
        with_skills_off(&mut data);
        assert_eq!(data, again, "once");
        pyyaml::to_json(&data)["skills"]["disabled"].clone()
    }

    #[test]
    fn every_name_is_added_once_and_the_person_s_kept() {
        let all = serde_json::json!(["google-workspace", "himalaya", "teams-meeting-pipeline"]);
        assert_eq!(disabled("model:\n  default: glm\n"), all);
        assert_eq!(disabled("skills:\n  disabled: null\n"), all);
        assert_eq!(
            disabled("skills:\n  external_dirs: [x]\n  disabled: [plant-care, himalaya]\n"),
            serde_json::json!(["plant-care", "himalaya", "google-workspace", "teams-meeting-pipeline"])
        );
        // as `hermes config set skills.disabled` writes a list, and one name alone
        assert_eq!(
            disabled("skills:\n  disabled: \"['plant-care']\"\n"),
            serde_json::json!(["plant-care", "google-workspace", "himalaya", "teams-meeting-pipeline"])
        );
        assert_eq!(disabled("skills:\n  disabled: plant-care\n")[0], "plant-care");
        let mut data = pyyaml::load("skills:\n  external_dirs: [x]\n").unwrap();
        with_skills_off(&mut data);
        assert_eq!(pyyaml::to_json(&data)["skills"]["external_dirs"], serde_json::json!(["x"]));
    }
}
