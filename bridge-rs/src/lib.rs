//! BipAgents bridge: TTS by sentence, file drop, APNs push and the Boîte
//! for Hermes agents (see ../README.md).
//!
//! Rust port of `bridge/bipbridge` (Python): the same routes, JSON, files on disk, config and CLI. One Rust module
//! per Python module, same name.

pub const VERSION: &str = "0.1.0";

/// A function not ported yet that the core calls on its normal path (startup, the auth middleware): it does
/// nothing instead of panicking, so the core runs and its tests pass. Its owner replaces the call with the port.
#[macro_export]
macro_rules! not_ported {
    ($what:expr) => {
        tracing::trace!(what = $what, "not ported yet")
    };
}

/// A dict as Python's `Dict[str, Any]` (insertion order kept).
pub type Dict = serde_json::Map<String, serde_json::Value>;

// -- core (plumbing that is not a Python module) ---------------------------------------------------
pub mod assets;
pub mod py;
pub mod web;

// -- core ------------------------------------------------------------------------------------------
pub mod app;
/// « Mets à jour l'app »: the oldest app builds this bridge works with, and routes retired for old apps (1.1).
pub mod app_floor;
pub mod app_help;
pub mod auth;
pub mod config;
pub mod guard;
pub mod hermes;
/// Native Rust agent runtime embedded behind hidden switch (`BIPAGENTS_RUST_AGENT=1` or `[hermes] rust_agent = true`).
pub mod agent_runtime;
pub mod hermes_prompts;
pub mod lan;
pub mod tls;
pub mod logs;
pub mod loop_brake;
pub mod go_on;
pub mod main_cli;
pub mod storage_watch;
pub mod space_tidy;
pub mod heavy_work;
pub mod held_approvals;
pub mod feature_tips;
pub mod first_name; // the guide asks the person's first name once
pub mod freed_memory;
pub mod old_results;
pub mod beta_measures;
pub mod store;
pub mod threads;
pub mod instant_reply;
pub mod notifications;

// -- push-runs -------------------------------------------------------------------------------------
pub mod apns;
pub mod approval_command;
pub mod approval_level;
pub mod approval_text;
pub mod approvals_log;
pub mod made_files;
pub mod cited_files;
pub mod command_box;
pub mod credit;
pub mod cronwatch;
pub mod no_reply;
pub mod reply_cut;
pub mod hermes_footer;
pub mod hermes_halts;
pub mod hermes_rows;
pub mod fcm;
pub mod media;
pub mod spoken;
pub mod outbox;
pub mod posted;
pub mod live_activities;
pub mod phone_copy;
pub mod push;
pub mod relay;
pub mod runs;
pub mod sleep;

// -- voice-speech ----------------------------------------------------------------------------------
pub mod durations;
pub mod erase; // what holds a conversation's words, and how it goes
pub mod live_brief;
pub mod live_calls;
pub mod live_turns;
pub mod numbers_fr;
pub mod pronounce;
pub mod pronunciations;
pub mod speech_intl;
pub mod textproc;
pub mod tts;
pub mod voice_escalate;
/// Private helpers of the voice-speech modules (Python's `re`/`str` semantics, num2words).
pub mod voice_speech;
pub mod voices;

// -- agents ----------------------------------------------------------------------------------------
pub mod agent_groups;
pub mod agent_notify;
pub mod agent_proactive;
/// « Mémoire partagée » per agent, off by default on an outside model (no Python counterpart).
pub mod agent_shared_memory;
/// Whether an agent's model is outside our European providers and the person's own (no Python counterpart).
pub mod outside_model;
pub mod msg_queue;
pub mod agent_feed;
pub mod agent_shares;
pub mod read_shares;
pub mod templates;
pub mod templates_catalogue;
pub mod templates_scrub;
pub mod templates_words;
pub mod agents_admin;
/// Spare agents made ahead, so a new agent is files only (no Python counterpart).
pub mod agent_making;
pub mod agent_pool;
pub mod agent_prepare;
/// How each agent answers: short, balanced, detailed or the person's own style (no Python counterpart).
pub mod answer_style;
/// The person's time zone and standard dates (no Python counterpart).
pub mod data_export; // « Télécharger mes données »: the person's archive, from the app (26/11)
pub mod dates;
pub mod device_keys;
pub mod door_tls;
pub mod family_agent;
/// The family Carnet's sommaire: its categories, its copy, kept searches, relayed (brick S6, no Python counterpart).
pub mod family_cards; // someone of the family has an agent act: its person's card
pub mod family_carnet;
/// The family agent and its members' calendars, each on her own place (no Python counterpart).
/// « L'agent de projet »: an agent for one occasion whose thread friends follow (no Python counterpart).
pub mod friends_cards; // friends tap a shared project's votes and checklists
pub mod shared_expenses; // a shared project's account: who paid what, balances, the fewest transfers
pub mod project_agent;
pub mod family_news;
pub mod family_relay;
pub mod family_rendezvous;
pub mod family_seal;
pub mod body_limit;
pub mod files;
pub mod files_kept;
pub mod household_asks;
pub mod households;
pub mod own_skills;
/// Nous Research's hosted services (Connectors, guest identity) off in the profiles the bridge manages.
pub mod no_nous;
/// Hermes' bundled skills that sign in to Google, Microsoft or a mailbox their own way, off where no_nous writes.
pub mod skills_off;
pub mod profile_files;
pub mod skill_library;
/// Credentials and the shared hub: the person's agents keep theirs there, a project agent leaves it at once.
pub mod own_space;
pub mod own_space_back;
pub mod peers;
pub mod beneath;
pub mod bot_hosts;
pub mod sandbox;
pub mod sandbox_adopt;
pub mod sandbox_sites;
pub mod send_check;
pub mod send_guard;
pub mod sent_files;
pub mod service_files;
pub mod service_titles;
pub mod services;
pub mod shares;
pub mod names; // the app's things by their names in the person's language
pub mod souls;
pub mod space;
pub mod space_heal;
pub mod spaces;
pub mod ssh_keys;
pub mod steps;
/// The styled documents skills (decks and Word documents), in place of Hermes' `powerpoint` and `docx`.
pub mod style_skills;
/// What each kind of agent keeps in view of Hermes' tools (token diet, phase 2).
pub mod tool_access;
pub mod tool_asks;
pub mod tool_diet;
pub mod turn_thinking;
/// What the agent does now, for the apps (`turn.status`, 16/11).
pub mod turn_status;
/// A message sent mid-turn before the agent acted: the turn started again with it.
pub mod turn_restart;
/// A card « Oui / Non » while an agent's call waits: a form to a new site, an event deleted (audit 17/11).
pub mod person_ok;
/// The bridge's own words for a person in their language: the class guard (tracker row `bridge-texts-language`).
#[cfg(test)]
mod person_texts_tests;
#[cfg(test)]
pub(crate) mod test_process;
pub mod tool_kinds;
/// The providers EUrouter tries first, for its prompt cache.
pub mod model_route;
pub mod model_choice;

// -- tools-knowledge -------------------------------------------------------------------------------
pub mod agent_email;
pub mod agent_email_smtp;
pub mod agent_files;
pub mod give_file;
pub mod agent_hops;
pub mod agent_messages;
pub mod agent_pairs;
pub mod agent_tools;
pub mod mcp_sessions;
pub mod archives;
pub mod whatsapp_import;
pub mod assistant_import;
pub mod favicons;
pub mod accords;
pub mod agent_create;
pub mod guide;
pub mod guide_team;
pub mod launch;
pub mod welcome;
pub mod background_turn;
pub mod handback;
pub mod bg_work;
pub mod health;
pub mod jobs;
pub mod key_comments;
pub mod task_cost;
pub mod mail_scan;
pub mod mail_rules;
pub mod mail_tidy;
pub mod card_place;
pub mod mailbox;
pub mod map_route;
pub mod exercises; // the real movement of a gym exercise in an agent's page
pub mod map_tiles;
pub mod meet;
pub mod maps;
pub mod memory_edit;
pub mod shared_memory;
pub mod shared_pages;
pub mod shared_files; // the files sent to a shared agent, its pool on the owner's place, everyone's who uses it
pub mod family_thread; // the family agent's one conversation, common to the whole family
pub mod doc_text; // a document's words (PDF, Word, Excel, PowerPoint, OpenDocument, text) for a tool-less turn
pub mod memory_language;
pub mod message_search;
pub mod notebook;
pub mod notes_import;
pub mod page_check;
pub mod pages;
/// Pages that remember: each agent page's own store, its one door, the agent's reading (15/11).
pub mod page_store;
pub mod phone_asks;
/// The phone exit (docs/phone-exit.md): a site that refuses servers, through the person's phone after a card; on by default
/// on the offer's places (phone_exit/by_default.rs).
pub mod phone_exit;
pub mod phone_rights;
pub mod reminders;
pub mod rules;
pub mod rules_live;
pub mod rooms;
pub mod routines;
/// A routine's « when » in plain words, ready to show (never a cron expression on a screen).
pub mod schedule_words;
// plans an agent proposes on its own (proactive agents, part 3)
pub mod plans;
/// « Initiative » smart: any action the agent can really do, checked; the day's passes (proactive agents 3b).
pub mod offer_ideas;
mod offer_model;
pub mod open_screen;
// what the agents do on their own: its owner, its end, where it answers, a repair or a stop (proactive agents, part 4)
pub mod task_frame;
pub mod rooms_handoff;
pub mod rooms_memory;
pub mod rooms_remote;
pub mod rooms_tasks;
pub mod routes;
#[doc(hidden)]
pub mod tool_answers; // how the bridge's MCP servers answer: refusals plain, real failures « don't retry » (Hermes' breaker)
pub mod tools_knowledge; // the group's private helpers (pub for its golden tests)
pub mod weather;

// -- browsers-places -------------------------------------------------------------------------------
pub mod browser_mcp;
pub mod site_memory;
pub mod browser_watchdog; // the agents' browsers that stopped answering, or burn CPU for nothing, restarted
pub mod fast_browser; // « Navigateur rapide »: our browser for the agents of a Hermes the person brought (opt-in)
pub mod challenge_hand; // a bot check that still blocks the visible browser, told to the person
pub mod browsers;
pub mod caldav;
pub mod connections;
pub mod drives;
pub mod drives_write;
pub mod obsidian;
pub mod obsidian_ob;
pub mod google_calendar;
pub mod outlook; // « Outlook »: a Microsoft account's mail, calendar and contacts through Graph (off by default)
pub mod outlook_calendar;
pub mod outlook_contacts;
pub mod outlook_mail;
pub mod outlook_rules; // an Outlook mailbox's standing rules (mail_rules.rs' own, filed by Graph)
pub mod outlook_watch; // an Outlook mailbox's new mail for the routines and the rules (Graph, from where it was left)
pub mod calendar;
pub mod card_details;
pub mod card_fill;
pub mod card_pay;
pub mod page_snapshot;
pub mod page_total;
pub mod pay_line;
pub mod handover;
mod home_link;
pub mod limited_use;
pub mod link_wallet;
pub mod cards;
pub mod cloud_setup;
pub mod console_removed; // the web console, gone in 1.1: its file deleted at start
pub mod start_over; // « Remettre à zéro »: the place empties itself and starts again as new
pub mod seat_nudge; // the guichet's doorbell: a place's seat agent looks at its orders now
pub mod contacts;
pub mod desktop;
pub mod desktop_page;
pub mod desktop_read;
pub mod login_fill;
pub mod place_backup;
/// A bipagents.com hostname and its Let's Encrypt certificate for a place of the offer (no Python counterpart).
pub mod place_cert;
pub mod proxy_header;
pub mod place_move;
pub mod update_drain;
pub mod used;
pub mod place_import;
pub mod send_to_place;
pub mod vault;
pub mod vault_contacts;
pub mod vault_line;
pub mod vault_logins;
pub mod vault_match;
pub mod vault_used;
// connectors an agent makes on request (2026-10-28): their secrets, their store and approval, their runs
pub mod connectors;
pub mod connectors_run;
pub mod triggers;
pub mod triggers_mail;
pub mod urgent_pay;
pub mod watchers;
/// An agent's Hermes restarted when there is a reason (memory, unhealthy, requested), only when idle (2026-10-28).
pub mod agent_restart;
/// « Ce que tes agents font tout seuls »: routines, tasks, scans and scheduled connectors in one list (2026-10-28).
pub mod autonomous;
pub mod second_look;
pub mod secrets;
/// The vault's keys sealed by a place key, under both halves (this server's, the key service's): lot 1 of « Clé du
/// coffre » (16/11), off unless the place is enrolled (`bipbridge vault-keys enable`).
pub mod sealed_keys;
/// The agents' Hermes copies of the vault in memory, on a place enrolled for sealed keys: lot 2 of « Clé du coffre ».
pub mod hermes_control;
pub mod hermes_copies;

pub use app::AppState;
