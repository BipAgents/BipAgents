# Hermes patches for older BipAgents installations

Patches for [Hermes Agent](https://github.com/NousResearch/hermes-agent) by Nous Research, for installations where Hermes still runs the agents.
BipAgents 1.3 runs its own [Rust engine](../../bridge-rs/src/agent_runtime/). A fresh install neither installs
Hermes nor applies this series to an existing personal Hermes. Archive imports and older installations can still apply patches. The notes below describe the Hermes runtime.

- **Hermes base:** the stable release **v0.23.6** (`a6d60eda2a`, 2026-12-02), in `BASE`; the installer pins it
  (`HERMES_COMMIT`, installer/bipinstall/hermes.py). Every patch applies cleanly there, in order.
- **Apply** from the root of a Hermes checkout at that commit: `git apply hermes/patches/<patch>`, in order.
- Until 2026-11-01 the base was `517b5e10f` (upstream `main` of 2026-10-08): that set, its `next/` variants and the
  sections of the patches dropped since (0001, 0004, 0012; 0014 on 2026-11-04) are in git history (`git show 7618e0a1:hermes/patches/`).
- From 2026-11-01 to the move to v0.23.1 the base was v0.22.5 (`bf0203a794`): that set (20 patches, 0006, 0019 and
  the routine parts of 0008 and 0015 included) is in git history (`git show a2a5659f1:hermes/patches/`). Retired on
  the move: see « Moving to v0.23.1 » below.
- From 2026-11-10 to the move to v0.23.5 the base was v0.23.1 (`3b42157858`): that set (23 patches, 0030 included) is
  in git history (`git show 4af6e1554:hermes/patches/`). See « Moving to v0.23.5 » below.
- From 2026-12-01 to the move to v0.23.6 the base was v0.23.5 (`a428f5344f`): that set (25 patches) is in git history
  (`git show ed029a17b:hermes/patches/`). See « Moving to v0.23.6 » below.

**Upstream.** 0005 is proposed as NousResearch/hermes-agent#136660: since v0.23.1 the patch is that PR's head
(`7d21b3b98a`) as is. The autumn clock change fix of the old 0008 is proposed as #146444 (open). Candidates for small
upstream PRs: 0027, 0025, 0020, 0026, 0011, 0017, 0009's `!name`, 0013.

| Patch | Files touched (v0.23.6) |
|---|---|
| 0005 vault fills after the browser restarted | `tools/browser_vault_tool.py` |
| 0007 `browser.vault_only` | `tools/toolsets.py` |
| 0008 time zone: in the terminal, followed without a restart | `hermes_time.py`, `terminal_backends/environment.py` |
| 0009 tool search `!name`, compact skill categories | `tools/deferral.py`, `tools/tool_search_catalog.py`, `agent/prompt_builder.py` |
| 0010 empty replies: changed retries, tool calls written as text, all tools after markup | `agent/leaked_tool_calls.py` (new), `agent/turn_*.py`, `agent/chat_completion_helpers.py` |
| 0011 titles with GLM: thinking floored to low | `agent/auxiliary_reasoning_floor.py` |
| 0013 MCP results: vault passwords scrubbed | `tools/mcp/handlers.py` |
| 0015 time anchor: the time with each message | `agent/prompt_builder.py`, `agent/system_prompt.py`, `persistence/sqlite/conversation/_store/sql_common.py` |
| 0016 one `message_agent`, the bridge's (0012 folded in) | `tools/message_agent_tool.py`, `agent/tool_snapshot.py` |
| 0017 address items with name, phone, e-mail | `agent/vault_store.py`, `agent/vault_login_classifier.py` |
| 0018 guest turns: closed tools, no USER.md | `agent/guest_turn.py` (new), `agent/*`, `gateway/platforms/api_server*.py`, `gateway/session_api_turn.py`, `gateway/session_execution.py`, `gateway/run_turn_runner.py` |
| 0020 Runs API: each model call's usage (`model.usage`) | `agent/turn_usage.py`, `gateway/platforms/api_server_runs.py`, `gateway/session_api_turn.py`, `gateway/run_turn_runner.py` |
| 0021 an API client's own Bot Chat stays an API conversation | `gateway/platforms/api_server_bot_chat.py`, `gateway/session_bot.py` |
| 0022 tools in one canonical order (`tools.order_first`) | `tools/tool_order.py` (new), `tools/schemas.py`, `agent/tool_snapshot.py` |
| 0023 a system prompt stable across conversations (prefix cache) | `agent/prompt_cache_notes.py` (new), `agent/system_prompt.py`, `agent/turn_context.py`, `agent/agent_init.py`, `tools/memory_tool_store.py` |
| 0024 tools refused for one turn (`model_options.closed_tools`) | `agent/closed_tools.py` (new), `agent/agent_runtime_helpers.py`, `agent/tool_executor.py`, `gateway/platforms/api_server.py`, `gateway/run_turn_runner.py` |
| 0025 a colon mid-sentence no longer holds back a streamed reply | `agent/chat_completion_helpers.py` |
| 0026 Runs API: `todo.updated`, the agent's task list (backport) | `gateway/platforms/api_server_runs.py` |
| 0027 a safety-refused API turn no longer locks its conversation | `gateway/run_turn_runner.py` |
| 0028 MCP calls carry their session to a server that asks (`call_context`) | `tools/mcp/client.py`, `tools/mcp/handlers.py`, `tools/mcp/registration.py` |
| 0029 calls to a `call_context` server go side by side per session | `tools/mcp/client.py`, `tools/mcp/handlers.py`, `tools/mcp/sampling.py`, `tools/mcp/server_run.py` |
| 0031 a program the sandbox's memory ceiling stopped says so | `terminal_backends/docker.py`, `tools/code_kernel_remote.py` |
| 0032 a hub agent's background sub-agent reports back (shared `api_server` listener) | `gateway/run_notifications.py` |
| 0033 an explicit `reload-plugins` wakes the profile's parked MCP servers | `tools/mcp/discovery.py`, `gateway/run_plugin_rewire.py` |
| 0035 a deferred tool the conversation called by name stays in the request | `agent/called_tools_kept.py` (new), `agent/turn_api_request.py` |
| 0036 a conversation's approval request carries the gate's `pattern_key` | `gateway/session_pending_controls.py` |
| 0037 optional reference-manual skills exempted from mandatory `skill_view` (`metadata.hermes.optional`) | `agent/prompt_builder.py` |
| 0038 stop a background task after three consecutive refusals of the same call, skip follow-up calls and return the reason in Runs usage | `agent/closed_tools.py`, `agent/tool_guardrails.py`, `agent/turn_finalizer.py`, `gateway/platforms/api_server_runs.py`, `gateway/run_turn_runner.py`, `tests/agent/test_bip_task_refusals.py`, `tests/agent/test_turn_finalizer_cleanup_guard.py` |

## How the patches are kept

**They are exported from a git branch** (`scripts/hermes-patches.sh`), not edited by hand: the series is a branch of
commits on upstream Hermes at `BASE`, one commit per patch, its message the patch's title and a `Bip-Patch: <file
name>` trailer, which names the file (stable numbers: a dropped patch leaves a gap). In any clone of
NousResearch/hermes-agent (`git clone --filter=blob:none` is enough):

```sh
scripts/hermes-patches.sh branch  ~/src/hermes hermes/patches                    # bip/patches-v0.23.5 from the files
# … fix, test, commit (git commit --fixup=<commit> + git rebase -i --autosquash for a change to one patch) …
scripts/hermes-patches.sh export  ~/src/hermes bip/patches-v0.23.5 hermes/patches
scripts/hermes-patches.sh check   ~/src/hermes hermes/patches                    # the installer's own apply, on BASE
```

A move to a newer Hermes: `branch`, `git rebase --onto <new base> <old base> <branch>` (resolve, run the touched
modules' tests), `export <hermes> <branch> hermes/patches <new base>` (BASE rewritten, files of dropped patches
removed), the installer's `HERMES_COMMIT` moved, and this README. Then `check`: it also reads, at the new BASE, the
words of Hermes the bridge tells its questions by (scripts/hermes-texts-check.py, the card payment's since 29/11): run
it with `--write` and `cargo test` until both agree. `export` writes `git format-patch` files with fixed
settings (`--full-index`, `--zero-commit`, no signature): the same commits give the same bytes (the hash of these files
is the version id of the servers' shared Hermes).

**How the installer puts them on.** Each patch as is (`git apply`); one that no longer applies (a Hermes updated past
`BASE` with `hermes-update`) is merged with `git apply --3way` from the full blob ids its index lines carry, guarded
(`hermes.apply_3way`): `--3way --check` reports success on a merge with conflicts, and `--3way` works through the
index, so the installer stages the touched files, merges for real, puts them back as they were on a conflict or when
nothing changed, and leaves the index as a plain `git apply` does. On `BASE` the fallback never runs. A patch also
reverse-checks alone on the fully patched tree, so a second run sees it as already there. `hermes-update` runs
`hermes update --keep-stash`: whatever is still changed in Hermes' code after our patches came off (a patch of an
older BipAgents) stays parked in `git stash` instead of coming back on the new version.

## 0005 — vault fills after the browser restarted

**Problem.** A vault fill reaches the page through the task's CDP supervisor. When the browser goes away (closed after
being idle, restarted), the supervisor gives up after a few reconnects and leaves the registry. The next fill (and its
origin check) then asks the local agent-browser daemon for a browser, never the one configured in `browser.cdp_url`:
with a sandboxed terminal that daemon is in the sandbox, and the fill fails with « Could not determine the current
page origin » for the rest of the conversation, even once the configured browser is back. With a browser that an MCP
server starts on demand (BipAgents' visible browser), that is any conversation that outlives one browser.

**What the patch does.** With a configured browser (`browser.cdp_url` or `BROWSER_CDP_URL`) and no live supervisor,
`_ensure_supervisor` attaches to that browser again, its endpoint resolved afresh (a restarted Chromium has a new
browser id). The origin read (`_eval_js`) goes through the same attach before falling back to the CLI. Without a
configured browser nothing changes. Since v0.23.1 (where `_eval_js` already goes through `_ensure_supervisor`, and
upstream attaches only to the task's own `browser_exec` session) the patch is the head of #136660 as is: the configured
endpoint first (`get_cdp_override`, resolved afresh), then the session's.

**Files.** `tools/browser_vault_tool.py`, `tests/tools/test_browser_vault.py`.

**Tests.** Checked end to end against a live gateway on v0.22.5: in one conversation, a fill, the browser closed, then
started again and a second fill. Proposed upstream with three tests: NousResearch/hermes-agent#136660. On v0.23.1: the
PR's tests in `tests/tools/test_browser_vault.py`; the fill after a restart of the visible browser is for the bench.

## 0006 — a peer's reply comes back to an api_server session (retired on v0.23.1)

Retired on the move to v0.23.1 (2026-11-10, Alex's decision): 0016 hides Hermes' built-in `message_agent` wherever the
bridge's MCP `message_agent` is offered (every BipAgents place), and the bridge caps the hops itself
(`agent_messages.rs` `MAX_HOPS`), so the built-in's synchronous path no longer runs. The text is in git history
(`git show a2a5659f1:hermes/patches/0006-bot-mode-sync-peer-reply.patch`).

## 0007 — `browser.vault_only`: the vault without Hermes' own browser

**Problem.** An agent with its visible browser (BipAgents' container: a real Chrome on a screen the person watches in
the app's « Bureau ») browses with the `stealth` MCP tools. Hermes' `browser` toolset has to stay on for the vault
(`browser_vault_*` ride with it and fill that same Chrome through `browser.cdp_url`), which also gives the agent
Hermes' own browser tools (`browser_navigate`, `browser_snapshot`, `browser_exec`…). The agent used them too: on a
browser container stopped while unused they fail (nothing starts it on a DevTools connection), and what they do is
not what the person sees started from « Bureau ».

**What the patch does.** With `browser.vault_only: true` in the profile's config, the tool selection keeps only the
`browser_vault_*` tools of the `browser` toolset; every other `browser_*` tool is left out, as if its toolset were
off. Without the key nothing changes. The bridge sets it for every agent whose visible browser is on (at its setup,
and at the bridge's start for those set up before).

**Files.** `model_tools.py` (`_select_tool_names`); new `tests/tools/test_browser_vault_only.py`.

**Tests.** `tests/tools/test_browser_vault_only.py` (3). v0.23.x's `browser` toolset is `browser_exec`, `browser_cdp`,
`browser_dialog` and `browser_vault` (the `browser_navigate`… tools are gone): the test names those since v0.23.1.

## 0008 — the person's time zone: in the terminal, and followed without a restart

**Problems.** (1) The configured `timezone` reaches the prompts and `execute_code`, but not the terminal: `date` or a
script run with the terminal tool tells the server's time (or the container's UTC). (2) Hermes caches the zone per
config path: a bridge that rewrites `timezone` (the person's phone moved to another zone) is not followed until the
gateway restarts.

**What the patch does.**
- The zone cache is keyed by the config's version as well as its path (`config_backend.config_version_or_none`, the
  file backend's leads with its modification time): a rewritten `timezone` applies at the next call, without a
  restart.
- Terminal commands (every backend: local, docker, ssh…) run after `export TZ=<the profile's zone>` when one is
  configured (not on Windows); an inline `TZ=… cmd` still wins.

**Files.** `hermes_time.py`, `tools/environments/base.py`; new `tests/tools/test_profile_timezone_followed.py` (a
rewritten zone read without a restart, the terminal's `TZ`).

**Retired on v0.23.1** (2026-11-10, Alex's decision): the routine half of the patch, `cron.timezone` (routines kept at
home time) and one run per wall-clock time across the autumn change in `compute_next_run`. BipAgents' routines run on
the bridge, Hermes' `cronjob` toolset is off (`tool_diet.rs`), so nothing of it ran. The clock change fix is proposed
upstream as #146444. The text and its tests (`tests/cron/test_cron_wall_clock_once_and_zone.py`) are in git history
(`git show a2a5659f1:hermes/patches/0008-timezone-routines-wall-clock.patch`); the patch file is renamed
`0008-timezone-terminal-followed`.

**Bridge side.** The bridge writes `timezone` (the phone's zone, at once) in each agent's profile; without this patch
it restarts the agent's gateway instead so `timezone` is read again. The `cron.timezone` it may still write is ignored.

## 0009 — tool search: some MCP tools kept direct, rarely needed skill categories by name only

**Problem.** Measured on 2026-10-24 (scripts/token-lab): each model call carried ≈ 19.3k input tokens, 11.8k of them the
schemas of the Hermes core tools, and 40 of 126 tool calls were `tool_search`/`tool_describe` round-trips (a full call
each) before the agent could use one of the bridge's own tools. `tools.tool_search.defer` (517b5e10f) can put a core
tool behind the search, but every MCP tool always goes there: an agent can't keep the 5–8 bridge tools it uses all the
time in view. And the skills index lists the description of every bundled skill (≈ 1.5k tokens), coding agents' and
music generation's included, with no setting to shorten it short of disabling skills (which `skill_view` then refuses).

**What the patch does.**
- `tools.tool_search.defer` accepts `!<name>`: that tool stays direct even if it is an MCP or plugin tool. A list
  without such entries behaves as before.
- `skills.compact_categories` (a list of top-level categories): those categories are listed by name only in the
  system prompt, as the coding posture already does for its own; their skills still load with `skill_view`.

- No count in `tool_search`'s description (« Search additional tools… », was « Search 83 additional tools ») nor in
  the catalog's group headings (« bipagents tools: », was « (36) »): the count changed with the kind of session and
  the MCP servers' state (82/83/84 on 3 November), and each change cost the prompt cache everything after that tool,
  the whole system prompt (≈ 11k tokens). A tool more or less still changes the listing from its line on.

**Files.** `tools/tool_search.py`, `tools/tool_search_catalog.py`, `agent/prompt_builder.py`; since v0.23.1 also
upstream's `tests/tools/test_tool_search_listing_layout.py` (its group heading without the count; v0.23.1 builds the
heading at the end and drops it for a one-tool group, which the patch keeps).

**Bridge side** (bridge-rs/src/tool_diet.rs). Per kind of agent, the bridge writes the defer list (Hermes' defaults, the
core tools the kind rarely needs, `!mcp__bipagents__<tool>` for its most used cheap tools) and the compact categories.
Without the patch the `!` entries match nothing and the skills index stays whole: the core tools are still deferred,
the bridge tools stay behind the search, as before.

## 0010 — empty replies: tool calls written as text become calls, retries that change the request

**Problem.** Measured on 2026-10-27 with DeepSeek-V4.1-Flash on the person's own OpenAI-compatible server (Wellness on
aibox, then reproduced with real Hermes against the same server): an agent whose history holds many direct calls to a
tool that the token diet (0009 + the bridge) has since put behind `tool_search` keeps calling it directly, in its native
markup (DeepSeek DSML: `<｜DSML｜ invoke name="mcp__bipagents__health_summary">…`). The server only turns calls to the
request's tools into `tool_calls`: the markup comes back as plain `content` (streamed with thinking on, or not streamed)
or is swallowed (streamed without thinking: `"\n\n"`, 51 completion tokens). Hermes saw an empty answer and its ladder
resent the same request (nudge, prefills, three empty retries); the server is deterministic, so each came back the same
and the person got « ⚠️ No reply: dgx-spark didn't produce a reply this time, even after retries… /model ». With thinking
on, the same ladder also resends a request whose thinking already ate the turn (a prefill ending on an assistant row
comes back reasoning-only).

**What the patch does.**
- A reply without `tool_calls` that is nothing but tool-call markup in a known native format (DeepSeek DSML, DeepSeek
  V3 `<｜tool▁call▁begin｜>…`, Hermes/Qwen `<tool_call>{…}</tool_call>`) becomes real calls
  (`agent/leaked_tool_calls.py`), within strict limits (security audit 2026-10-27, finding 12: markup in a page the
  agent read must never run):
  - only for a custom OpenAI-compatible server (`provider == custom`) or a model whose name contains `deepseek`
    (`RECOVERY_PROVIDERS` / `RECOVERY_MODEL_MARKERS`, a small explicit list); every other provider is left alone;
  - only when the model's own assistant message, `<think>`/reasoning blocks and whitespace aside, is ONLY that markup:
    any prose around it, a code fence or a quote mark, and nothing is run; tool results and other roles never are;
  - only exact names offered in this request: direct when the tool is in the request, else through `tool_call` when
    it is in the session's deferred set (same scope check, approvals and hooks as any deferred call). A suffix match
    (a dropped MCP server prefix) or an unknown name is dropped, never dispatched; when nothing is left the reply is
    empty and the changed empty retries below point the model at the listed tools and `tool_search`.
- A streamed empty reply whose tokens never arrived (completion tokens > 0, no content, reasoning or tool call) is asked
  again once without streaming, so the server's held-back text reaches the parser.
- Every recovery call (post-tool nudge, thinking prefill, empty retry) goes out with thinking off: Hermes' one-shot
  reasoning-off override (`reasoning_effort: none` / `reasoning: {enabled: false}`), and for a custom server on a local
  address (or one already sent template kwargs) `chat_template_kwargs: {enable_thinking: false, thinking: false}`.
- The empty retries never resend the same request: the first ends with « answer now in plain text, or call a listed
  tool (others: tool_search, then tool_call) », the second (the last) asks for plain text and goes without tools; then
  no more (the deterministic-empty guard no longer cuts them short, a reduced cost budget makes the one retry the last).
  Since v0.23.5 that ending is upstream's request-only hint on the outgoing copy of the last user or tool row (as its
  own nudge and thinking-only reminder): nothing synthetic is stored.
- Logs, never content: the empty reply's shape (message and stream-delta field names with sizes, content vs visible
  length, the tag names in it, tokens, finish reason, stream, thinking, last roles, last tool names) and « Tokens
  generated but not surfaced »; « Tool call written as text turned into N real call(s) »; « Answered without thinking
  after an empty or thinking-only response ».

**Files.** `agent/leaked_tool_calls.py` (new), `agent/turn_response_intake.py`, `agent/turn_empty_response.py`,
`agent/turn_api_request.py`, `agent/turn_api_call.py`, `agent/chat_completion_helpers.py` (stream delta fields),
`agent/turn_final_response.py`, `agent/turn_context.py`; new `tests/agent/test_empty_response_answers_without_thinking.py`
(18 tests); `tests/agent/test_run_agent.py`: three empty-retry tests now expect 1 call + 2 changed retries.

**Tests.** The new file, `tests/agent/test_run_agent.py` and the empty-response, prefill, guard, fallback and reasoning-off suites: 366
passed (Python 3.14). The whole `tests/agent/` has the same failures with and without the patch (environment: no
Anthropic SDK, provider snapshots). End to end with real Hermes against DeepSeek on the person's server
(a conversation with four direct calls to a health tool, then the tool deferred and the session's frozen tool list
cleared): before, 6 turns out of 6 failed (4 « No reply », 2 with the raw DSML markup as the answer); after, 6 out of 6
answered with the tool's data, through `tool_call`. The same with the tool gone altogether (not even behind the
search): before 2 of 2 failed, after 4 of 4 answered (the model, told the tool is not there, says it cannot read the
data). That last run predates the 2026-10-28 restriction: an unknown name is now dropped instead of called, so the
model is pointed at the listed tools by the changed empty retry rather than by the unknown-tool answer (not re-run end
to end yet).

Restriction of 2026-10-28 (audit finding 12): 6 tests in the new file (markup alone from a custom server or a DeepSeek
model recovered; the same markup in prose, fenced, quoted, in a tool result or from another provider not; unknown and
suffix names dropped) — 4 of them fail on the previous version of the patch. With it, the new file,
`tests/agent/test_run_agent.py` and the dropped-call, empty-response, prefill and tool-call repair suites: 373 passed
(Python 3.14); the whole series 0001…0010 passes `git apply --check` on `517b5e10f`.

**Bridge side.** The bridge keeps direct every tool an agent has been calling (tool_diet.rs), so the trigger should not
come back; this patch is the net under it.

**A reply that is only call markup (2026-12-07, v0.23.6).** The same trigger came back with GLM-5.3-Flash on the
person's own server (Wellness, 07/12, ~150 messages, ~81k tokens): after a bridge restart `tool_search` deferred 109
tools, the model called one by name in its native form (`<tool_call>name</tool_call>`, `content_markup=['tool_call']`,
62 characters, `visible_chars=0`) and the ladder's last try, without tools, got GLM's `arg_key`/`arg_value` markup back:
`empty_response_exhausted` at every « continue ». No format is taught for it (Alex's decision): when the empty reply's
content is only tags (any tag but reasoning ones: `call_markup_only`, from `_markup_names`) and the session defers tools,
the next request offers **every** tool, the deferred ones too, at the tail of the list (`one_shot_request_tools`,
`deferred_tool_defs` in `agent/turn_api_request.py`, flag `_ephemeral_all_tools`), and the ladder never goes without
tools after such a reply. The server then reads the call in the model's own format; a call by real name to a deferred
tool goes through `tool_call` (upstream's `_route_deferred_call`, v0.23.2+). Without the tool search the ladder is as
before. Patch 0035 keeps the trigger away: the tools a conversation called by name stay in its requests.

## 0011 — conversation titles with GLM: never thinking « none »

**Problem.** Hermes titles a conversation with one small call made with thinking off (`reasoning_config={"enabled":
False}`, `agent/title_generator.py`). GLM through EUrouter accepts that request but answers with empty content, so
every conversation of an offer agent (GLM-5.3 Flash) stayed untitled. Hermes already lifts thinking-off aux calls to
`low` for routes that refuse the disable (`agent/auxiliary_reasoning_floor.py`), but it learns that from a 400, and GLM
never sends one.

**What the patch does.** `known_reasoning_floor` also floors up front a model whose name (last path segment) starts
with `glm`: its thinking-off aux calls (the title, and any other aux lane that disables thinking through
`_build_call_kwargs`) go out at `reasoning: low`. Other models are untouched; an enabled config (the agent's own
level) is never changed. Hermes-side because the bridge doesn't make titles (it only reads them).

**Files.** `agent/auxiliary_reasoning_floor.py`, `tests/agent/test_auxiliary_reasoning_floor.py` (1 new test). Since
v0.23.6, also `tests/plugins/model_providers/test_fireworks_profile.py`: upstream's Fireworks wire-shape cases used a GLM
model (`glm-5p2`), which this patch floors; they now use a non-GLM model (they still check Fireworks' own thinking-off
encoding, `reasoning_effort: none`), and a new case says a GLM title call goes out at `low` there too (red without it).

**Tests.** `tests/agent/test_auxiliary_reasoning_floor.py` and `tests/agent/test_title_generator.py`: 98 passed, 1
failed with and without the patch (`test_marker_prefix_matches_gateway_constant`, Python 3.12 typing in the test
environment). `git apply --check` passes on `517b5e10f` (no other patch touches these files) and on `97a9ae8ee`.
Not yet run end to end against EUrouter.

## 0013 — MCP tool results: vault passwords scrubbed

**Problem.** Hermes registers a password with its redaction boundary when `browser_vault_fill` types it, and scrubs
it from its own `browser_*` results. An agent with its visible browser browses with an MCP server instead (`stealth`,
patch 0007): a page script run there (`execute_script`) reading the field the vault just filled sent the password to
the model untouched. A login the app's bridge typed when creating an account (bridge-rs/src/vault_logins.rs) was never
registered at all.

**What the patch does.** Every MCP tool result, before it reaches the model, goes through the same exact-bytes scrub
(`«redacted-vault-secret»`), against the registered values plus every login password of the profile's vault (read
again only when the vault file changes), each also in its JSON-escaped forms (a server's JSON text block inside the
handler's own JSON). Text without a vault password is untouched, so what the model sees only changes when it would have
seen a password.

**Limit.** Exact bytes only: a script that transforms the value (reversed, encoded, split) still gets something out.
Hermes' vault tools tell the agent never to type a password itself, the bridge's account tools never to read a
password field back; this is the net under those rules, not a wall against an agent that wants the password
(browser/README.md, Limits).

**Files.** `tools/mcp_tool_handlers.py`; new `tests/tools/test_mcp_vault_scrub.py` (3 tests).

**Tests.** The new file (3 passed; its handler test fails without the patch) with `test_mcp_tool.py`,
`test_mcp_structured_content.py`, `test_mcp_image_content.py`, `test_mcp_empty_error_message.py`: 137 passed, 5 failed
for a missing Pillow in the test environment (`test_mcp_image_content.py`'s native image tests), Python 3.12. No other
patch touches the file; `patch --dry-run` passes on `517b5e10f` and `97a9ae8ee`.

## 0015 — the current time with each message, never from the terminal

**Problem.** Agents got the date wrong in conversations that last days (Alex, 2026-10-29: « C'est super important »).
Hermes' system prompt carries « Conversation started: … » and, once rebuilt on a later day, « Today's date (as of the
last context rebuild): … »; the prompt is only rebuilt at a compaction and the model server's cache keeps it, so that
date goes stale. Its execution guidance also tells the model « Current time, date, timezone → use terminal (e.g.
date) » and « 'What time is it?' → run `date` »: a tool call each time (slow, costly) while the stale date still wins,
and servers run in UTC.

**What the patch does.** (a) The two terminal-for-time lines leave the execution guidance (and its line → tools
map). (b) The « as of the last context rebuild » line is replaced by one constant line, `NOW_LINE_HINT`: when a
message starts with a `bip:now` line, that line is the current date and time, trust the latest one, don't check the
clock with a tool; without one (a messenger's or the CLI's turn on the same Hermes: no bridge put it), check the clock
with a tool when the exact time matters (review 2026-11-03, H8). It never changes, so the prompt stays byte-stable for
the whole conversation. The conversations' lines come from the bridge and the apps (bridge-rs/src/dates/now.rs): in
the new user message, never in the system prompt, so the cache holds; the apps hide every `<!--bip:…-->` note.
(c) **Retired on v0.23.1** (2026-11-10, Alex's decision): a now line in each Hermes routine run's prompt. BipAgents'
routines run on the bridge, and upstream's own `[CURRENT RUN TIME]` (#82826) is in v0.23.x. (d) A session's preview
(the head of its first user message, 60 characters) skips a leading now line, else every conversation's preview would
be the line.

**Files.** `agent/prompt_builder.py`, `agent/system_prompt.py`, `hermes_state_common.py` (`_PREVIEW_CONTENT_SQL`),
`tests/agent/test_system_prompt.py` (the two tests that expected the old line); new `tests/agent/test_now_line.py`
(no terminal-time hint, the preview; the 5 routine tests went with (c)).

**Tests.** The new file with `test_system_prompt.py`, `test_system_prompt_switch_invalidation.py`,
`test_prompt_builder.py`, `test_cron_wall_clock_once_and_zone.py`, `test_cron_prompt_injection.py`,
`test_scheduler.py` and the other cron prompt tests (`test_prompt_cache_boundary.py`, `test_notepad.py`,
`test_cron_context_from.py`, `test_cron_script.py`, …), Python 3.12, all patches applied: the same failures as
without it (missing `requests` and other packages in the test environment), the 7 new tests pass. `git apply --check`
passes after 0001–0014, `patch --dry-run` on upstream `main` (`8acb7f6580`). An upstream PR candidate: there the
marker would be neutral (`bip:` is BipAgents' notes prefix) and the hint shown only when a client stamps its
messages.

On v0.23.5, upstream's `tests/gateway/test_journey_compress_restart_fifo.py` (both cases) fails with this patch, and
**that is the test's fixture, not a defect** (03/12): the hint makes every system prompt ~60 tokens longer, so its
loopback model's automatic compression (threshold 12,000 tokens) starts one turn earlier (`pressure-3` instead of
`pressure-4`, printed from the test), and `PRESSURE_1`, which the test expects inside the summarized middle, is then in
the kept tail. Without the hint line: compression at `pressure-4`, green. Compression, the FIFO and the restart behave
the same; only where the boundary falls moves.

## 0016 — `message_agent`: the bridge's, even in the Bot Chat

*0012 (« the Bot Chat shows one `message_agent` »: the MCP one dropped where the built-in is offered) is folded in
since v0.22.5: what is left is 0016's rule, and 0012's unused `drop_mcp_message_agent` is gone.*

**Problem.** Since 2026-10-29 the bridge's `message_agent` (`mcp__bipagents__message_agent`) asks the other agent in
the two agents' own conversation « A ⇄ B » (bridge-rs/src/agent_pairs.rs), not in the target's « Bot Chat », the
person's main conversation with it (Alex: « Les échanges entre 2 bots dans une conversation à part »). Hermes'
built-in still writes into the target's Bot Chat (through the bridge's peer routes, `hermes peer dm`), and 0012 kept
the built-in in the Bot Chat: an agent asking from its own Bot Chat still filled the other one's.

**What the patch does.** The other way round from 0012, on top of it: where the built-in would be injected
(`ensure_message_agent_tool`, once per turn, and `_reinject_authorized_dynamic_tools` on an MCP rebuild) and an MCP
tool named `mcp__<server>__message_agent` is in the staged list, the built-in is not added, and a copy added before
the MCP tools were listed leaves the list and `valid_tool_names`. One way to write to an agent everywhere, the
bridge's, and every exchange in its pair's conversation. Without such an MCP tool (an install without the bridge, an
agent linked to nobody) the built-in is injected as upstream. Deterministic for the session, so the prompt cache
holds. The bridge's tool behind the tool search counts too (`mcp_message_agent_offered`: the deferred names of the
session, when `tool_call` is there): on 3 November Prof's bridge `message_agent` was deferred, its Bot Chat got the
built-in and its other conversations had none (7.8k tokens of cache lost going from one to the other).
0012's `drop_mcp_message_agent` stays, unused; a separate patch so an install that has 0012 gets this one as a new fix
(`hermes-update --fixes-only`).

**Files.** `tools/bot_mode_dm.py`, `tools/mcp_tool_agent.py`; 0012's `tests/tools/test_bot_mode_dm_one_message_agent.py`
rewritten for the new rule (8 tests, one for a deferred bridge tool).

**Tests.** `patch --dry-run` after 0006 and 0012 on `517b5e10f`; the files compile (`py_compile`). The test file was
not run on the Mac (no Hermes test environment there): run it with `tests/tools/test_bot_mode_dm.py`,
`test_bot_mode_dm_sync_peer.py`, `test_refresh_agent_mcp_tools.py` and `test_bot_mode_probe.py` before the release.
The bridge's side: black-box `test_agent_messages.py` and `test_agent_pairs.py`.
## 0017 — address items carry a name, a phone and an e-mail

**Problem.** BipAgents keeps « Coordonnées » in its vault (bridge-rs/src/vault_contacts.rs): a full name, a postal
address, phones and e-mails. Hermes' `address` items keep the six address fields only, drop any other, and refuse an item
without street, city, postal code and country: a form's name, phone and e-mail fields stayed empty, and an entry with
a name and an e-mail only could not reach the agent's browser at all.

**What the patch does.** `ADDRESS_FIELDS` also maps `full_name` → `name`, `phone` → `tel` and `email` → `email`
(WHATWG autocomplete tokens); an address item needs at least one field, none in particular. The checkout classifier
targets those tokens (by autocomplete, an `<input type=email>`, labels such as « E-mail », « Téléphone », « Nom
complet », and an `<input type=tel>` after the other heuristics, since a card number is often one). A payment item has
none of these fields, so a card fill never types into them. The bridge sends one phone and one e-mail (the first of
each) and the country as its ISO code (a country `<select>` matches it by its option values).

**Files.** `agent/vault_store.py`, `agent/vault_login_classifier.py`; 2 tests in `tests/tools/test_browser_vault.py`.

**Tests.** `tests/tools/test_browser_vault.py` and `tests/agent/test_vault_store.py` on the three files of
`517b5e10f` with the patch, Python 3.12: the 2 new tests pass, the other results are the same as without the patch
(22 failures for modules missing from that minimal test tree: `tools.registry`, `agent.vault_backends`…). No other
patch touches these files; `patch --dry-run` passes on `517b5e10f`, `97a9ae8ee` and upstream `main` (`0b4481ad9c`).
Without it, the bridge still keeps and reads the entry (its handle `bridge` when Hermes refuses it), and the browser
fills the address fields only.

## 0018 — guest turns: only the guest's tools, no USER.md

**Problem.** BipAgents lets someone other than an agent's person talk to it: a relative with an agent shared with
them, a member with the family's agent, another household's agent, a relative's agent in a discussion
(bridge-rs/src/agent_shares.rs, family_agent.rs, peers.rs, rooms_remote.rs). The bridge refuses its own MCP tools that
reach the person's data during such a turn, but Hermes' own tools (terminal, files, browser and its vault fill, code
execution, `session_search` over the person's past conversations, memory writes, routines, `send_message` /
`message_agent`, delegation, skills) were closed by instructions only, and Hermes put the person's profile (USER.md)
in every turn's system prompt. « Pas tes secrets » has to hold by permissions.

**What the patch does.** A `POST /v1/runs` or `POST /api/sessions/{id}/chat[/stream]` body may carry
`guest_turn: {"tools": [names]}` (new `agent/guest_turn.py`). For that turn only:
- **tools**: the agent built for the turn keeps the listed MCP tools (`mcp__<server>__<tool>`) and the listed Hermes
  tools of `NATIVE_TOOLS` (`web_search` only), each in view even when the tool search defers it (raw catalog,
  `skip_tool_search_assembly`); any other name in the mark is dropped, never opened. The list is put back after the
  per-turn `message_agent` injection and before the system prompt is built (`narrow`), and every model request sends
  only those tools (`build_api_kwargs`), whatever a pinned `tools[]` merge or an MCP refresh added;
- **dispatcher**: any other tool a model names anyway is refused (`{"error": …closed during this turn…}`) in Hermes'
  policy gate (`tool_executor._dispatch_authorized_once`, before plugin hooks, guardrails and dispatch: both the
  sequential and the concurrent path) and in `invoke_tool`;
- **prompt**: USER.md is left out (`_user_profile_enabled = False`), the working directory's context files too
  (`skip_context_files`, with `load_soul_identity` so SOUL.md, the personality, stays); MEMORY.md stays. The prompt
  is built for the turn and never stored on the session, nor the session's tool pin restored or written: the
  person's own next turn in that session gets their usual prompt and tools back;
- **memory**: no memory or skill nudge, no background review, no external memory provider (not checked out for the
  session, shut down if the config built one): nothing the guest says is written into the agent's memory or skills;
- a guest turn runs in this process, never handed to a Desktop holding the Bot Chat live;
- a malformed mark fails the request (400 `invalid_guest_turn`): a client asking for a closed turn never gets an
  open one. Without the mark nothing changes.

**Limits.** The turn still sees its session's history (a relative's own conversation; for another household's agent,
the target's Bot Chat, which is how Hermes peers talk) and MEMORY.md, common by decision 3A (2026-10-25). A compaction
during a guest turn stores the guest's prompt on the rotated session until its next rebuild (only the household Bot
Chat case mixes guest and owner turns). `/v1/chat/completions` and `/v1/responses` ignore the mark (the bridge never
sends guest turns there).

**Files.** `agent/guest_turn.py` (new), `agent/chat_completion_helpers.py`, `agent/tool_executor.py`,
`agent/agent_runtime_helpers.py`, `agent/conversation_loop.py`, `agent/turn_context.py`,
`gateway/platforms/api_server.py`, `gateway/platforms/api_server_runs.py`; new `tests/agent/test_guest_turn.py`
(17 tests) and `tests/gateway/test_api_server_guest_turn.py` (9 tests).

**Tests.** Run on the Mac (2026-10-29, Python 3.14, `uv sync --frozen --group dev --extra messaging` on `517b5e10f`
with 0001–0018): the two new files, 26 passed; with `test_system_prompt*.py`, `test_turn_context*.py`,
`test_tool_executor_checkpoint_paths.py`, `test_inline_tool_executors_memory_args.py`,
`test_chat_completion_helpers_provider_sort.py`, `tests/gateway/test_api_server_runs.py`,
`test_session_chat_approval.py`: 241 passed; the dispatch and Bot Mode suites (`test_interrupt.py`,
`test_concurrent_interrupt.py`, `test_sequential_tool_timeout.py`, `test_start_order_gate.py`, `test_shell_hooks.py`,
`test_memory_provider.py`, `test_tool_call_incremental_persistence.py`, `test_tool_result_memory_trim.py`,
`test_interrupt_issuer_attribution.py`, `test_bot_mode_dm*.py` incl. 0016's, `test_refresh_agent_mcp_tools.py`,
`test_bot_mode_probe.py`): 264 passed, 15 skipped, the same with and without the patch. The bridge's side:
`agent_shares.rs`, `peers.rs` unit tests and the black-box `test_shared_agents.py`, `test_family_agent.py`,
`test_rooms_guests.py`, `test_households_and_peers.py` (the mark on each path). The real-model check is in
internal/next/relative-turns.md.

## 0019 — routines made in a conversation report to it (retired on v0.23.1)

Retired on the move to v0.23.1 (2026-11-10, Alex's decision): routines run on the bridge, which no longer writes
`cron.session_reports` and keeps Hermes' `cronjob` toolset off, so none of it ran (its `tool_call` labels, origin
session, 20 000-character limit). The text is in git history
(`git show a2a5659f1:hermes/patches/0019-routines-report-to-their-conversation.patch`).

## 0020 — the Runs API reports each model call's usage as it ends (`model.usage`)

**Problem.** A run on the Runs API gives its token usage once, in `run.completed` (and the run's status), and none at
all for a run stopped before its end. The bridge caps each agent's turn in a room's team work at `[rooms]
team_turn_tokens` (200k), so it estimated a turn's tokens from its tool steps (its earlier turns' tokens per call, 20k
at least). In the rooms bench of 2026-11-01 a DeepSeek turn reached 249k in 5 tool steps: after big file reads each
call read about 41k, and the estimate never reached the cap.

**What the patch does.**
- `agent/turn_usage.py` (`record_response_usage`, the one place every model call's usage goes through): once the
  session counters hold a call, its provider usage (the dict already built for the context engines) goes to
  `agent.call_usage_callback` when one is set. A response without usage reports nothing (no guess); a failing
  callback is logged at debug level and never touches the turn. Nothing else sets the callback: other surfaces see
  no change.
- `gateway/platforms/api_server_runs.py`: a run of `POST /v1/runs` sets that callback, and each call becomes a
  `model.usage` event on the run's stream, before the tool events of that call:

  ```json
  {"event": "model.usage", "run_id": "…", "timestamp": 1793000000.0, "call": 3,
   "input_tokens": 43500, "output_tokens": 1200, "cache_read_tokens": 40900, "cache_write_tokens": 0,
   "reasoning_tokens": 0,
   "totals": {"input_tokens": 125000, "output_tokens": 2100, "total_tokens": 127100,
              "cache_read_tokens": 110000, "cache_write_tokens": 0, "reasoning_tokens": 700}}
  ```

  `call` is the agent's API call count (`API call #n` of its log line, usage-less calls included); `input_tokens` is
  the whole prompt, cache reads included, as in the terminal `usage`; `totals` are the run's so far, in the terminal
  `usage` shape plus `reasoning_tokens` (the run's agent is made for the run, so they start at 0). The apps ignore
  the event; the bridge's run hub (runs.rs) keeps the latest totals and the last call's input.

**Files.** `agent/turn_usage.py`, `gateway/platforms/api_server_runs.py`; new
`tests/gateway/test_api_server_runs_model_usage.py` (7 tests: the callback after the counters, nothing without usage,
a failing callback, the payload, the run event, a run streaming two `model.usage` before `run.completed` with
matching totals).

**Tests.** On the Mac (2026-11-01, Python 3.14, `517b5e10f` with 0001–0020): the new file, every
`tests/gateway/test_api_server*.py` and the agent tests that touch usage or the conversation loop (95 files): 1998
passed, 6 skipped, 1 failed (`tests/agent/test_plugin_prompt_sections.py`, order-dependent: it passes alone, with and
without 0020). The bridge's side: rooms.rs (`turn_limit`, the turn loop), runs.rs (`RunUsage`, `cap`), jobs.rs
(`live_usage`) and `tests/agents_rooms_relay.rs`.

## 0021 — an API client's own « Bot Chat » stays an API conversation

**Problem.** v0.22.5 (session authority) treats the profile's conversation titled « Bot Chat » as Bot Mode's canonical
chat, a LOCAL session whose only writer is the authority FIFO. Every text turn into it through the API doors
(`POST /v1/runs`, `POST /api/sessions/{id}/chat[/stream]`, `_admit_to_live_bot_chat` → `admit_peer_turn`) is admitted
to that FIFO as a peer's message, and a Bot Chat made by a plain `POST /api/sessions` (an `api_` row) is « a
conversation no FIFO can own »: the first such turn moves it aside as « Bot Chat (API <id>) », history included, and
mints a new empty local Bot Chat (`displaceable_bot_chat`, `_create_bot_chat`). The bridge makes each agent's main
conversation exactly that way and runs it through the Runs API. Found by the 2026-11-02 release bench: after the
update every agent's main conversation restarted empty; the run's stream carried only `run.completed` (no text, no
tool events, no `model.usage`); a clarify failed (« la destination a refusé »). A `POST /api/sessions {"title":
"Bot Chat"}` (the installer's, `agents_admin.rs`') even minted the local chat directly (`create_peer_bot_chat`), so a
fresh agent's main conversation was the FIFO's from the start. Side conversations and photo turns (a non-string
`input`) were not affected.

**What the patch does.** A Bot Chat made by a plain API create (`source` `api_server`, no local chat in its lineage:
`session_bot.api_bot_chat`) is the API client's conversation:
- `create_peer_bot_chat` leaves a create without a source (or `api_server`) to the ordinary handler: an API row. A
  peer's own create (`hermes peer dm` sends `source: bot_peer_dm`) still mints the local chat;
- `displaceable_bot_chat` never names it: no door moves it aside;
- `admit_peer_turn` leaves its turns to the API doors (None), which run them as API turns, as before session
  authority: streamed text, tool events, `model.usage`, approvals, clarify. A peer's turn sent through those doors
  runs there too (BipAgents sends agent-to-agent messages to the pairs' own conversations anyway: agent_pairs.rs);
- the local doors (`bot_relay.deliver`, a cron `bot-chat` delivery) are refused for it instead of moving it.
Every other Bot Chat (local, CLI/Desktop history, messaging rows, rows a peer minted through the API) is unchanged.

**Upstream.** Worth proposing as a profile setting (an API client that owns its Bot Chat, e.g.
`bot_mode.api_owned_bot_chat`), since upstream moves API rows aside on purpose (MSG-21, #140769) for Desktop users.

**Files.** `gateway/platforms/api_server_bot_chat.py`, `gateway/session_bot.py`; new
`tests/gateway/test_api_bot_chat_stays_api.py` (6 tests, 5 fail without the patch); in
`tests/gateway/test_peer_dm_bot_chat_headless.py` the moved-aside rows are a peer's (`bot_peer_dm`).

**Tests** (2026-11-02, Python 3.12, `uv sync --frozen --group dev` on `bf0203a794` with the set): the new file, every
Bot Chat / peer DM / authority-runs suite of `tests/gateway` (`test_peer_dm_*`, `test_bot_authority`,
`test_bot_chat_*`, `test_*bot_chat*`, `test_api_authority_runs`, `test_api_runs_native_session_refusal`,
`test_owner_loop_writes_*`), `tests/tui_gateway/test_profiles_list_canonical_session.py`,
`tests/hermes_cli/test_peer_cmd.py`: all pass. The bridge's black-box suite fakes it (`bbkit/fakes.py`: a local
Bot Chat's turns go to a FIFO, an API one's stream). End to end on a lab place (Hetzner cax21, GLM-5.3 Flash,
2026-11-02): installed on the old pin (public 827274a, Hermes 517b5e10f), two turns in an agent's main conversation,
then moved to v0.22.5 with this set and the branch's bridge: the same conversation (same id, 8 messages) kept its
history and answered from it, streamed `message.delta`, `model.usage`, tool events, a clarify (`clarify.request` →
answer → `clarify.settled`), an approval (`approval.request` → once → `approval.settled`) and an agent-to-agent
`message_agent`; no « Bot Chat (API …) » anywhere. A new agent made afterwards got an API Bot Chat (`api_…`,
`api_server`) that streams, runs tools and approvals the same way.

## No patch: `clarify` in the API toolset (2026-11-02)

v0.22.5's `hermes-api-server` toolset leaves `clarify` out (« no interactive UI tools like clarify »), and the lists
`hermes tools enable/disable --platform api_server` saves name only what was on: on an updated place or a new agent the
model had no question tool and the app's question card never came (the old pin's Hermes gave it to API runs; 0001's
Runs API side is now upstream's, its tool was not). Fixed in config, not in Hermes: `platform_toolsets.api_server`
always carries `clarify` (the bridge at each start and for each new agent, `tool_diet.rs` `with_clarify`; the
installer on the hub profile every agent is cloned from and the update migration `2026-11-02-clarify-tool`, both
through `hermes tools enable clarify --platform api_server`). The apps never show that switch.

An existing conversation needs nothing more: the api_server builds a fresh agent for each run from the config
(`_create_agent` → `_get_platform_tools`), and a continuing session's pinned tools[] keeps its order but appends the
tools the fresh build adds (`tools/mcp_tool_agent.py` `restore_agent_tool_prefix`); a Bot Chat also rebuilds its
system prompt once, its capability epoch covering `platform_toolsets` (`tools/bot_mode_probe.py`). A model that said
« I have no clarify tool » earlier in the same conversation may keep saying so from its history.

**Lab** (2026-11-02, Hetzner cax21, GLM-5.3 Flash): installed on public 827274a (Hermes 517b5e10f; every profile's
saved `api_server` list already without `clarify`), one turn in the « daily » agent's main conversation, then moved to
v0.22.5 with this branch's bridge (`lab.py hermes` + `local --commit 6961a432 --no-patches`): the bridge's start added
`clarify` to the four agents' lists (other entries kept); a question card (`clarify.request` → « 14 h » →
`clarify.settled` → « Tu as choisi le train de 14 h. ») in that same main conversation (same id, from before the
upgrade), in a new side conversation, in a second agent's main conversation, and in the main conversation of an agent
made afterwards (a spare taken: `clarify` written when it got its tools).

## Moving to v0.23.5 (2026-12-01)

The series rebased from v0.23.1 (`3b42157858`) on v0.23.5 (`a428f5344f`, 2026-11-27), branch `bip/patches-v0.23.5`,
the installer pins v0.23.5 (`HERMES_COMMIT`). Analysis and Alex's decisions (01/12: 1.2.1, servers only): BipAgents-reprise
`passation-pro/briefs/hermes-mise-a-jour-impact.md`; the work and its measures: `passation-pro/briefs/hermes-0.23.5.md`.
25 patches, every one applies with `git apply` on `a428f5344f`, in order (`scripts/hermes-patches.sh check`): 22
rebased, 0030 retired, 0032 (now 0036), 0033 and 0034 new. Each patch was cherry-picked from `v0.23.1..bip/patches-v0.23.1` onto v0.23.5:

| Patch | On v0.23.5 |
|---|---|
| 0005, 0007, 0009, 0011, 0017, 0025, 0026, 0027, 0031 | apply as is; tests of 0005 (the page session v0.23.5 pins), 0027 (persistence's `retain_refused_turn_for_display`) follow |
| 0016 one `message_agent` | applies; its fake agent gives Bot Mode a storage handle (title and home through persistence); and the bridge's `message_agent` is looked for only where the built-in would be offered or is there: its deferred-names lookup builds every tool's definition, which loaded the delegation plugins' code in a safe-mode worker (upstream's `test_safe_mode` failed) |
| 0008 time zone | trivial: `BaseEnvironment` is also a `LongLivedProcessMixin` |
| 0010 empty replies | **redone in part**: upstream keeps empty-response recovery request-local (8edd3120da: the post-tool nudge and the thinking-only reminder are a hint on the outgoing copy of the last user or tool row, `_empty_response_retry_hint`; nothing synthetic stored). Kept: tool calls written as text (`leaked_tool_calls.py`), every recovery call without thinking, the non-streamed retry, the logs. The changed empty retries use upstream's hint too (« answer now… », the last one without tools): no `(empty)` assistant row nor user row stored any more; upstream dropped the success-time fallback notice there. Three tests of the new file follow (stored history unchanged, the hint on the outgoing copy) |
| 0013 MCP results scrubbed | trivial, beside upstream's `_tool_call_scope` (`for_model=native_images` kept); its handler test marks the tool read-only where v0.23.5 checks it again inside the call |
| 0015 time anchor | (d) moved: the preview SQL is in `persistence/sqlite/conversation/_store/sql_common.py` (`hermes_state_common.py` is a shell); its test imports from there |
| 0018 guest turns | rebased on the persistence layer: a malformed mark refused with `AuthorityRefusal('invalid_params')` (`RuntimeStoreError` is gone); the guest agent released after upstream's `persist_turn_cwd`; tests: `_ensure_store` (was `_ensure_session_db`), the turn cwd hooks stubbed. Coverage read again on v0.23.5: every model request goes through `_build_api_kwargs_for_mode`, every dispatch through `_dispatch_authorized_once` or `invoke_tool` |
| 0020 `model.usage` | rebased on the locked totals (`session_totals_lock` + `add_session_usage`); the call reported after the lock. A cache keep-alive (`prompt_cache_lifecycle/warmer.py`) adds its usage with `add_session_usage` alone: never a `model.usage` event |
| 0021 API Bot Chat | **redone** on the persistence API: `api_bot_chat(authority, row)` reads `store.sessions` and `store.lineage.tip` (a `SessionRecord` or a row mapping); its tests on the storage fixtures; 5 of 6 fail on v0.23.5 without it |
| 0022 tool order | trivial: the canonical order after upstream's `hosted_tool_refusal` filter |
| 0023 prompt cache | applies; its module imports `flatten_message_text` from `session_rules.turns` (`agent.message_content` moved: « has moved » at every turn's start, found by the Hermes suites) |
| 0024 closed tools | trivial after 0018; test: `_ensure_store` |
| 0028 call context | the call's `_meta` passed inside upstream's `_tool_call_scope` |
| 0029 calls side by side | **redone** on upstream's `_tool_call_scope`: a `call_context` server's call of a session takes `_RpcLock.for_session` there, its snapshot and prompt callbacks kept per session; upstream's elicitation flow (`_on_turn_thread`, the form asker, the consent) finds the call by the session the elicitation's `_meta` names (`call_for`), declined when it can't be told. Upstream's own parallel path (HTTP, no elicitation, `supports_parallel_tool_calls`) is unchanged; the pay server needs elicitation, so ours stays. Test fakes are trusted servers (v0.23.5's trust gate fails closed for a server no config names, 8faafbb18b). `_RpcLock` gives its inner lock's `_waiters` (upstream's `test_mcp_http_parallel_recovery` reads them); the tests' stand-in for `_resolve_server_key` takes any argument and the modules binding it are imported first (upstream's MCP tests run after them in one process) |
| 0030 Bot Desktop | **retired**: upstream's, identical |
| 0032 approval `pattern_key` (0036 since the merge into 1.2.1) | **new** (below) |
| 0033 reload wakes parked servers | **new** (below): the new agents' creation time on v0.23.5 |
| 0034 catalog parsed once | **new** (below): a profile's rescan cost ~1.4 s on v0.23.5 (~25 ms on v0.23.1) |

**With it.** The bridge: `manage_connections` behind the search (`HERMES_DEFAULT_DEFERRED`, upstream's default since
0.23.5; out of `COMMON_FIRST`); `security.redact_phone_numbers: false` in each profile (Alex 01/12: phone numbers shown
in replies, every other secret still masked); the `shell_rc_write` gate of 0.23.5 (a write to `~/.bashrc`…) read as a
file write; scripts/hermes-schema-check.py reads `persistence/sqlite/_schema_ddl.py` (golden: `sessions.prompt_cache_clock`
added, no column the bridge reads gone); the texts golden read again (unchanged). The installer: v54's removal of the
template's `prompt_caching.cache_ttl: "5m"` is a known rewrite of a move (`HERMES_REWRITTEN`); a wave going back to an
older shared Hermes stamps the place's config.yaml files down to what that Hermes writes (`shared_hermes.fit_config_stamps`:
v0.23.1 refuses every full save of a config stamped 54, `config_newer_stamp`).

**Tests.** `tests/agent`, `tests/tools`, `tests/gateway`, `tests/persistence_sqlite`, `tests/contracts`,
`tests/hermes_cli` with the series (Python 3.14.8, `run_tests_parallel.py`): 78 053 passed, 275 failed in 132 files;
each of them run alone with and without the series: 129 the same without it (the machine: no `keyring`, other
accounts' Hermes in /proc, install tests' git and npm, 300 s timeouts), 3 because of it: `test_safe_mode` (0016)
and `test_mcp_http_parallel_recovery` (0029), fixed; `test_journey_compress_restart_fifo` (0015's constant
`NOW_LINE_HINT` line, not its length), being looked at. The series' own test files: 777 passed. Details:
`passation-pro/briefs/hermes-0.23.5.md` (BipAgents-reprise).

## Moving to v0.23.1 (2026-11-10)

The series rebased from v0.22.5 (`bf0203a794`) on v0.23.1 (`3b42157858`), branch `bip/patches-v0.23.1`, the installer
pins v0.23.1 (`HERMES_COMMIT`). Analysis and Alex's decisions: BipAgents-reprise `hermes-0.23-final.md` (§3, §6 3-4).
19 patches, every one applies with `git apply` on `3b42157858`, in order (`scripts/hermes-patches.sh check`):
18 rebased, and 0027, new on v0.23.1 (found by the release bench, 11/11).

| Patch | On v0.23.1 |
|---|---|
| 0005 vault fills after the browser restarted | **rebased on #136660's head** (`7d21b3b98a`, written for these modules): applies as is |
| 0006 synchronous peer reply | **retired** (0016 + the bridge's hop cap) |
| 0007 `browser.vault_only` | kept; its test names v0.23's browser tools (`browser_exec`, `browser_cdp`) |
| 0008 time zone | **routine half retired** (`cron.timezone`, one run per wall-clock time; #146444 upstream); terminal `TZ` and the zone followed without a restart kept, keyed by `config_backend`'s version; file renamed `0008-timezone-terminal-followed` |
| 0009 `!name`, compact categories | rebased: v0.23.1 builds the group heading at the end (none for a one-tool group); the count dropped there, upstream's layout test follows |
| 0010 empty replies | rebased: `apply_one_shot_changes` beside v0.23.1's `_apply_user_turn_request_headers`; the request builder is now `build_request_payload` (also used by `ctx.side_question`) |
| 0011 titles with GLM | applies as is; upstream's new wire snapshot (`tests/fixtures/provider_wire_snapshot_variants.json`, `aux:zai` « off ») follows the floor |
| 0013, 0016, 0017, 0020, 0023, 0025, 0026 | apply as is (0023 needs 0018's `agent/guest_turn.py`) |
| 0015 time anchor | **(c) retired** (routine prompts; upstream's `[CURRENT RUN TIME]`); (a), (b), (d) kept |
| 0018 guest turns | rebased: v0.23.1 removed `browser_control` from `prepare_api_execution` (still accepted in a stored admission); `guest_tools` added there alone |
| 0019 routines report to their conversation | **retired** (the bridge no longer writes `cron.session_reports`) |
| 0021 API Bot Chat stays API | rebased: `displaceable_bot_chat` takes a `subject` and checks hand-offs (#143286), `_kept_local_history` decides on the tip; `api_bot_chat` still returns first; #144300's archived check (`_bot_chat_creation_id`) untouched |
| 0022 canonical tool order | rebased: v0.23.1 holds back a tool new only because its `check_fn` flipped (`held`); both merges keep that and insert the others at their canonical place (not the tail) |
| 0024 closed tools | applies after 0018 |
| 0027 refused API turn | **new**: v0.23.1's cleanup of a safety-refused turn (#149708) missed every API conversation (the bench: the next message refused too, for good) |

**Retired files.** A Hermes patched by an older BipAgents keeps those patches' files changed; they are listed in
`installer/bipinstall/to_bipagents.py` `EARLIER_FIX_FILES` (the 2026-11-01 switch did the same for 0001/0004), so a
move to BipAgents' Hermes parks them in `git stash` instead of refusing them as the person's own changes.

**Tests (v0.23.1).** (2026-11-10, build server, Python 3.14.8, `uv sync --frozen --extra messaging --extra anthropic
--extra mcp --extra cron --extra web --group dev` on `3b42157858` with the set; `scripts/run_tests.sh -j 4`, `nice 19`):
- the patches' own tests (23 files): all pass (588 passed, 4 skipped once `anthropic` is installed);
- `tests/tools` + the patches' files: 11 924 passed, 11 failed, 7 errors. Unpatched v0.23.1 fails the same
  `test_search_*` (4 + 1), `test_plugin_guard.py` (6 errors, « requires real uv ») and `test_fal_sdk.py` (no SDK).
  6 more came from 0022 itself: upstream's new `test_refresh_agent_mcp_tools.py` (3) and
  `test_tool_defs_memo_availability.py` (3) asserted that a late tool is appended at the tail. Decided 11/11: 0022's
  rule stays (the late tool at its canonical place, every tool already sent with its bytes and order), and the patch
  adapts those tests (renamed where they said « tail »): with `test_tool_order.py`, 43 passed;
- `tests/agent`, `tests/cron`, the gateway's Runs API / session / TurnRunner / agent cache / Bot Chat / peer suites
  and the first part of `tests/hermes_state` (run stopped at 57 % for the day's end): 17 781 passed; 10 files
  failing: 6 the same on unpatched v0.23.1 (`test_conversation_compression_manual`, `test_vault_key_storage` without
  `keyring`, `test_session_client_env`, `test_session_edit_policy`, `test_session_mutation_model`,
  `test_session_policy_refusal_fields`), `test_shell_hooks_tree_kill` and `test_provider_wire_snapshot_variants`
  (`aux:zai` « off »: 0011's floor, by design; the fixture is updated in 0011: 37 passed on 11/11);
- `test_shell_hooks_tree_kill.py` + `test_git_probe_tree_kill.py` (11/11): 12 passed, patched. The build server's
  runner starts its jobs with SIGINT ignored, so `test_interrupt_kills_hook_and_propagates` never gets its
  KeyboardInterrupt there (unpatched v0.23.1 fails it the same, after 300 s); run with Python's SIGINT handler put
  back (`signal.signal(SIGINT, default_int_handler)` before `pytest.main`), every test passes;
- the whole `tests/hermes_state` (11/11, `-j 6`): 222 files, 1 888 passed, 16 skipped, 1 failed:
  `test_write_lock_owner_attribution.py::test_live_writer_in_another_process_is_named_by_pid` (a 5 s deadline for
  another process's WAL lock under 6 workers): alone, 3 runs of 3 passed patched, and it passes unpatched;
- `installer/tests`: 339 passed, 2 skipped; `scripts/hermes-patches.sh check` passes; `branch` then `export` gives the
  same bytes.

**Release bench (11/11, real model GLM-5.3 Flash via EUrouter, lab places; `scripts/release-battery.sh --upgrade
--hermes-move`, `release-battery/hermes_bench.py`).** A place at the public release (v0.22.5 + its set) brought to the
candidate by a wave (root's shared Hermes built at v0.23.1, the place moved onto it), then the bench; beside it, the
same bench on a v0.22.5 baseline place (main-next) to tell a regression from the bench's own fragility:
- passed on v0.23.1, every run: the agents on 0.23.1, the main path in the Bot Chat and a conversation (streaming, a
  tool, `model.usage`), a question answered after 100 s (the bridge's hour, past upstream's 90 s), the prompt cache
  across conversations (third new conversation 100 % read from the cache; v0.22.5: 99.7 %), agent pairs and the hop
  cap, the vault fill after the stealth browser restarted (0005), the old data read after the wave, the time budgets
  (first words 1.8–2.5 s, Live 2.6–3.9 s);
- found and fixed: **0027** (a refused turn locked API conversations: reproduced twice, fixed, then passed); the move
  of a person's own Hermes (`--to-bipagents`, 517b5e10f → v0.23.1) rolled back on settings v0.23.1's own config
  migrations retire (`browser.extension_control`, v52; `agent.clarify_timeout` 3600 → 90, v53): `to_bipagents.py`
  `HERMES_RETIRED`/`HERMES_REWRITTEN`, then the variant all green;
- the bench's own fragility, fixed in the bench (each failed on v0.22.5 too, or was the model's wording): the approval
  is a vault fill (a SOUL.md write is never asked on a place), the compaction's tool turn names the weather tool, a
  reply « Ok 12 » counts;
- left, not Hermes: the room check (the bridge's own room router, a model call, sent « répondez-moi tous les deux »
  to one agent of two on every seeded place: 3 of 3 candidate runs and the seeded v0.22.5 baseline alike; both
  answered on unseeded places), one stale browser proxy after a wave (1 of 3 runs), one browser task at 50 s
  (budget 45; 26–39 s in the other runs).

**Prompt cache (token lab, the battery's scenario on GLM, `cache_breaks.py`).** Before (main-next, v0.22.5) and after
(v0.23.1 + this set, the lab place on its own Hermes): no lost tokens in either, inside a conversation or across
(prefix shared by a new conversation and a routine: 27.0k before, 26.9k after). Billed: 94.7 % of the input read from
the cache before, 88.7 % after; the whole difference is the very first call (4 096 of 24 449 cached after, 18 432
before): the provider's cache meets v0.23's rewritten tool descriptions once per prompt; every later step 98–99 %.

## Moving to v0.22.5 (2026-11-01)

The series rebased from `517b5e10f` on v0.22.5 (`bf0203a794`), branch `bip/patches-v0.22.5`; the installer pins
v0.22.5 and `hermes-update` is no longer held. Every patch applies with `git apply` on `bf0203a794`, in order, and with
`git apply --3way` (same tree); each reverse-checks alone on the patched tree (0012 did not, under 0016, which is why
`lab.py local` said « 0012 NOT applied (neither way) »). Its « 0010 NOT applied » had another cause: 0010 reverse-checks
on `517b5e10f` with the whole series, so the lab's Hermes carried an older text of 0010 (before the 2026-10-28
restriction), applied when that Hermes was built.

| Patch | On v0.22.5 |
|---|---|
| 0001 clarify in the Runs API | **dropped**: v0.22.5 has its own (`POST /v1/runs/{id}/clarify`, `clarify.request` / `clarify.settled` events, one `answer` string, no batch or cancel). The bridge moves to that contract. |
| 0004 images kept for follow-up questions | **dropped**: upstream #139873 (in v0.22.3: replayed from Hermes' own media copy, swept after 24 h). |
| 0005 vault fills after the browser restarted | **kept** (applies as is). The head of #136660 does not apply: it is written for main's later browser modules (`browser_session*`). Same behaviour as the PR (the configured browser first, resolved afresh); its three tests, adapted to v0.22.5's module names, added to `tests/tools/test_browser_vault.py` (2 fail without the patch). |
| 0006 synchronous peer reply | kept (applies as is). |
| 0007 `browser.vault_only` | kept; v0.22.5 has one vault tool, `browser_vault`, which the filter keeps (`browser_vault*`). New `tests/tools/test_browser_vault_only.py` (3 tests, 2 fail without the patch). |
| 0008 time zone, routines, wall clock | kept (applies as is; v0.22.5 has no per-job time zone yet). |
| 0009 tool search `!name`, compact skill categories | kept (applies as is). New `tests/agent/test_tool_search_keep_direct_compact_skills.py` (3 tests, all fail without the patch). |
| 0010 empty replies | kept (applies as is). |
| 0011 titles with GLM | kept; its test merged beside v0.22.5's new token-plan tests. |
| 0012 + 0016 one `message_agent`, the bridge's | **folded** into `0016-message-agent-the-bridges-everywhere` (0016's behaviour; 0012's unused `drop_mcp_message_agent` removed). No `0012` file. |
| 0013 MCP results: vault passwords scrubbed | kept; docstring names `browser_vault`; its handler test follows v0.22.5's `_call_tool_racing_stdio_death` signature. |
| 0014 routine results in plain UTF-8 | **dropped** 2026-11-04: the bridge keeps Hermes' `cronjob` toolset off (routines run on the bridge). |
| 0015 time anchor | kept **whole, part (c) included**: `[CURRENT RUN TIME]` in routine prompts is on upstream `main`, not in v0.22.5, so part (c) goes at the next base that has it. |
| 0017 address items with name, phone, e-mail | kept (applies as is). |
| 0018 guest turns | **rewritten** for the session authority (below). |
| 0019 routines report to their conversation | kept; one conflict (`NO_AGENT_WITHOUT_SCRIPT_ERROR` moved to `cron/jobs_invariants.py`). Its tests patch `hermes_cli.config` through `sys.modules` (an upstream test swaps the module; they failed in the full run, not alone). |
| 0020 `model.usage` per model call | **ported** (below). |

**0018 on v0.22.5.** A Runs API or session-chat turn no longer builds its agent in the request: it is admitted to the
session's durable FIFO (`admit_api_turn_async` → `session_admissions` row with an `api_turn_v1` payload) and run by
the session authority's `TurnRunner`, which reuses the session's cached agent. So:
- the doors (`POST /v1/runs`, `POST /api/sessions/{id}/chat[/stream]`) parse `guest_turn` as before (400
  `invalid_guest_turn`) and pass the tools to the admission, which stores them in the payload as
  `api_turn_v1.guest_turn = {"tools": [sorted names]}`: per admission, never in the session's saved settings (the
  person's next turn and the session's internal turns are theirs), and part of the exact-retry identity (the same
  Idempotency-Key without the mark, or with other tools, is `admission_conflict`). `check_api_turn` refuses a
  malformed stored mark (`invalid_params`), so a recovered turn never runs open;
- `prepare_api_execution` hands `guest_tools` to the execution; `_resolve_turn_agent` then builds that turn an agent
  of its own (`_build_fresh_agent` + `guest_turn.apply`), never taken from nor put in the session's agent cache (the
  person's cached agent, its prompt, tools and memory provider, are untouched), and `run_sync` releases it after the
  turn like an evicted agent (the session's sandbox, browser and background processes stay);
- the agent-side parts (tool list, dispatcher refusal, prompt without USER.md never stored, no memory writes) are
  unchanged; the direct path (no session authority) keeps the old `_create_agent(guest_tools=…)`; a guest turn is
  never handed to a live Bot Chat owner.
New `tests/gateway/test_api_guest_turn_admission.py` (5 tests: the mark in the admission and only there, retries,
a malformed stored mark, the fresh uncached agent, its release).

**0020 on v0.22.5.** `agent/turn_usage.py` applies as is. A run takes one of two paths on v0.22.5: the direct one
(no session authority: the run's own agent, `_create_agent`), where the callback is set as on `517b5e10f`; and the
session authority's (the canonical path of a running gateway), where the turn's agent is the session's cached one:
`wire_api_observers` sets `call_usage_callback` per turn and publishes `model.usage` fields to the run's observer
(a new `call_usage_callback` observer key, fenced to the running generation like the other sinks), with `totals`
counted from the turn's start (that agent's counters run across turns); `TurnRunner` clears the callback on every
turn. `run.completed`'s `usage` on that path had only `input_tokens`, `output_tokens`, `total_tokens` (the turn's
deltas): it carries the turn's `cache_read_tokens` and `cache_write_tokens` again. 2 new tests in
`tests/gateway/test_api_server_runs_model_usage.py` (both fail without the port).

**Tests** (2026-11-01, Python 3.14, `uv sync --frozen --group dev --extra messaging` on `bf0203a794` with the set):
- each patch's own tests, the new ones above included, and upstream's suites of the modules the set touches:
  `tests/agent`, `tests/tools`, `tests/cron` (one run: 23 240 passed; its 476 failures and 38 errors rerun alone:
  116 fail, the same 116 on unpatched v0.22.5 — missing optional SDKs (fal, Anthropic, Bedrock…), provider snapshots,
  network; the rest were order effects of the long run, `test_fal_sdk.py` does not collect without its SDK); the
  Runs API, session-authority, admission, TurnRunner and agent-cache suites of `tests/gateway` (`test_api_*`,
  `test_session_authority*`, `test_session_api*`, `test_session_ingress*`, `test_session_execution*`,
  `test_run_turn*`, `test_agent_cache*`, `test_bot_authority*`, 101 files): 672 passed, 4 skipped; the rest of
  `tests/gateway` and `tests/hermes_state` (two runs, the first stopped at an upstream test that hangs only in the
  long run, `test_discord_voice_stale_binding.py`, which passes alone with and without the set; the first without
  0020): 3 544 + 10 217 passed; their 17 + 59 failures rerun alone: 2 and 29 fail, the same on unpatched v0.22.5;
- `scripts/hermes-patches.sh check` (the installer's `apply_patches` on a clean worktree at `BASE`), `branch` then
  `export` giving the same bytes, and `git apply --3way` of the whole set on a clean v0.22.5: same tree as the branch;
- `installer/tests`: 304 passed, 3 skipped (new `test_hermes_patches.py`: the patches made on the pinned Hermes, a
  moved context merged with the index left alone, a conflict leaving nothing; `test_installer.py` pins `bf0203a794`
  and puts on the 15 patches; `test_hermes_update.py`: the update runs, with `--keep-stash`, no hold).
Not run end to end against a live gateway and a real model yet: the bridge's side of v0.22.5 and the lab bench come
first.

## 0022 — tools in one canonical order

**Problem.** The tool list heads every request (GLM's template renders it first), and a provider's prompt cache is
shared only as far as two requests are byte-identical. Hermes sorts the tools by name, so two agents differ from the
2nd or 3rd tool on (`browser_vault`, `clarify`, `execute_code`…) and share ≈ 100 tokens: each agent's first call,
and every routine, read nothing from the cache (cache audit of 2026-11-03, #1: ≈ 62k tokens a day for GLM). A tool
that arrives in a live session (an MCP list refresh) is appended, so that session's list is no longer the one a new
session builds.

**What the patch does.** `tools.order_first` (a list of tool names in config.yaml, written by the bridge: the 24 tools
every agent has, ≈ 9.1k tokens) puts those tools first in that order, every other tool after them by name; the tool
search's own tools take their place too. A tool added to a live session (`restore_agent_tool_prefix`,
`_merge_preserving_prefix`) is inserted at its canonical place instead of the tail: one break in that session, then
its list is again the one every new session builds. Without the setting: plain name order, as before.

**Files.** `tools/tool_order.py` (new), `model_tools.py` (`_compute_tool_definitions`), `tools/mcp_tool_agent.py`.

**Tests.** `tests/tools/test_tool_order.py`: common tools first then by name, two agents' common prefix byte-identical,
the same list from any input order (two starts), a later tool at its place. Since v0.23.1 the patch also adapts
upstream's late-tool tests (`test_refresh_agent_mcp_tools.py`, `test_tool_defs_memo_availability.py`), which expected
the tail: the late tool at its canonical place, every tool already sent with its bytes and order.

## 0023 — a system prompt stable across an agent's conversations (prefix cache)

**Problem.** The 3 November cache audit (`scripts/token-lab/cache_breaks.py` on the release lab's dumps): inside a
conversation the provider's prefix cache reads back 99 % of the previous call, but between conversations the start
of the prompt differs. Three sources are in Hermes' system prompt: the Bot Chat's « ## Messaging other agents »
section sat in the middle (after the context files, before the platform hint, skills and memory), so a Bot Chat and
the agent's other conversations shared only the first part; the memory blocks (MEMORY.md, USER.md, which BipAgents
keeps common to the person's agents) were taken at each session's start, so every write changed the end of every
later conversation's prompt, for each agent of the circle on a USER.md write; and the Runs API's `instructions` (a
room's rules, a background task's brief, a Live brief) were appended to the system prompt of each call. With a
template that puts the tools after the system prompt (DeepSeek), a change at its end also loses the ≈ 15k tokens of
tool schemas: measured 57k tokens a day for USER.md, 16k for a room.

**What the patch does.**
- The Bot Mode section (and its capability epoch line) goes to the volatile tier, after the memory and the profile
  line, just before the date line (which the Bot Chat also changes): the runtime block stays last, as
  `surface_switch` expects.
- `memory.prompt_refresh` (`daily` for an agent unless the profile says `session`; a bare `MemoryStore` keeps
  `session`): the system prompt shows the day's copy of the memory (`memories/.prompt-day.json`, written by the
  day's first load in the configured time zone; the live entries the tools use are always the files). What is
  written later reaches the model in a turn note (`agent/prompt_cache_notes.py`, on the per-turn channel of the
  skills-index note: joined to the API copy of the turn's message, persisted as its `api_content`): « Your memory
  changed after this conversation's system prompt was built… Now in your memory too: - USER PROFILE: … / No longer
  in your memory: … ». Each note states the full difference against the prompt (entries parsed from its blocks,
  against the files on disk now: another process may have written them), and a note is sent only when that
  difference is not the newest note of the transcript, so an agent knows in a later conversation of the day a fact
  it stored in an earlier one. No note on a guest turn (0018), threat-flagged entries never told. A compaction
  rebuild takes the day's copy too.
- On `api_server`, the run's instructions (`ephemeral_system_prompt`) leave the system prompt for a turn note
  (« [System: Instructions for this conversation, from the app…] »), sent when they are not the transcript's newest
  instructions note: a room's rules come once and again at a hand-over. A cached agent keeps them on
  `_run_instructions` (they are part of its cache signature). Other platforms keep upstream's behaviour.
  The bridge turns it on (`agent.instructions_as_note`, tool_diet.rs) and sends `instructions` only for a room's
  rules and a read-only share's: background turns (`after_call`'s included) and Live calls carry theirs in the turn's
  own message (a hidden note, the apps' call prelude), so nothing is told twice; the notes come after the message's
  text, so a Live warm-up and the call's first turn still share the prefix up to the prelude.

**Files.** `agent/prompt_cache_notes.py` (new), `agent/system_prompt.py`, `agent/turn_context.py`
(`_merge_gateway_notes`: instructions first, memory last), `agent/agent_init.py`, `tools/memory_tool_store.py`.

**Tests.** `tests/agent/test_prompt_cache_stable.py` (9): the Bot Chat section after the shared part; the day's copy
until the next day, `session` as upstream; a fact stored in an earlier conversation of the day told in the next
one's note, not told twice, its removal told; no note on a guest turn; instructions told once, again when changed,
untouched off `api_server`; both notes join the turn's message. Effect on the 3 November lab day, the dumps
rewritten as the patches would send them (internal/notes/cache-hermes.md): GLM, tokens lost between conversations
from these sources ≈ 16k → ≈ 1k; DeepSeek ≈ 73k → 0.

## 0024 — tools refused for one turn

**Problem.** In a Live call (4/11) the person asked how to pronounce a word and the agent started making an audio file
(`create_audio`) while they waited on the line. A voice call needs the agent to speak, not to make media or start long
work, but the person's own turns can't be closed as a guest's are (0018: no USER.md, no memory, a fresh agent).

**What the patch does.** A turn's `model_options` may carry `closed_tools` (tool names, a trailing `*` closing a
prefix, 128 at most): the dispatcher refuses those tools, the underlying tool of a `tool_call` included, with a reply
telling the model to say it instead and offer it for after the call. The request still offers every tool: the tool
list stays the one the agent's conversations send, so the model server's prompt cache keeps one prefix (cache audit
rule). Nothing else of the turn changes (prompt, memory, profile). `model_options` already rides every path a turn
takes (session chat and its stream, `/v1/runs`, the session authority's admission), so no new field is plumbed; the
mark is set again at every turn (`_create_agent` on the direct path, the TurnRunner's resolved agent), so a cached
agent's next turn runs them again. A malformed value closes nothing (logged). The bridge sends it on a Live call's
turns and warm-up (`bridge-rs/src/live_turns.rs` `LIVE_CLOSED_TOOLS`); a Hermes without the patch ignores the key.
Since 04/12 a turn may also carry `closed_tools_notes` (exact tool name → text of 600 characters at most): those
tools' own refusal in place of the voice call's, for a tool closed for another reason (the turn's other closed tools
keep the voice call's). The bridge closes `delegate_task` that way for a project agent
still in the shared hub, its first seconds while it moves into its own space (`bridge-rs/src/hermes.rs`
`with_closed_delegation`: what a sub-agent did there would be lost with the hub's copy, lab 03/12). A bad note (not
text, empty, too long) falls back to the voice call's words.

**Files.** `agent/closed_tools.py` (new), `agent/agent_runtime_helpers.py` (`invoke_tool`), `agent/tool_executor.py`
(`_dispatch_authorized_once`), `gateway/platforms/api_server.py` (`_create_agent`), `gateway/run_turn_runner.py`.

**Tests.** `tests/agent/test_closed_tools.py`: parsing (a malformed value ignored), the request's tools unchanged, the
next turn's tools back, exact names and prefixes refused, a turn's own note (and the fallback for a bad one),
`invoke_tool` and the policy gate refusing without running anything, `_create_agent` marking the agent from its
`model_options`. With 0018's tests and the gateway's turn runner
tests: green on v0.22.5 with the whole set, 0023 under it.

## 0025 — a colon mid-sentence no longer holds back the rest of a reply

**Problem.** Alex 5/11 (TestFlight 20261105.1253, agent Vie on GLM): « le premier mot arrive, puis tout d'un coup ».
The chat-completions stream holds text back while it may be an SSE block a provider echoed into the content
(`_provider_stream_text_may_be_sse`: `data: …`, `: comment`). It ran on every delta: a delta starting with a colon in
the middle of a line was taken for a comment line, and everything after it was held until a newline or the end of the
response. French typography puts a space before a colon (« fond : vers », a token " :"), so a one-paragraph French
reply showed its first words, then nothing, then the rest at once. Seen on the wire with a real v0.22.5 and a fake
model streaming a word every 25 ms: a 1.3 s gap at the " :", then the rest in one burst (Hermes' own `timestamp`s on
those events are all the same); upstream main (785c2e5110, 4/11) has the same check.

**What the patch does.** The guard starts only on a delta that begins a line (the response's first, or one right after
a newline); text it holds is judged as before (a real echoed block at a line's start still waits).

**Files.** `agent/chat_completion_helpers.py`, `tests/agent/test_streaming.py`.

**Tests.** `TestColonMidSentenceStreams`: each delta shown before the next chunk is read with « … fond », « : », « vers
… » (fails without the patch: held from « : » to the end), a `: keepalive` line at a line's start still held.
`test_streaming.py`, `test_partial_stream_finish_reason.py`, `test_error_classifier.py`: 257 passed, the same 5
failures as without the patch (Anthropic stream tests, this server's environment). The same fake model through a
gateway with the set + 0025: max gap 0.14 s (1.29 s without). `scripts/hermes-patches.sh check`: the set applies.

## 0026 — Runs API: `todo.updated`, the agent's task list (backport)

**Problem.** A Runs API client (the bridge) saw `tool.started` / `tool.completed` for `todo_list` but never the list:
the canonical turn's completion has no preview, the other path a 500-character cut of the JSON. The app's « Étapes »
card (bridge `steps.rs`, docs/conversations.md §6.3b) could show the agent's plan only once the turn's rows were stored.

**What the patch does.** After every Todo call that returns a list, the run's stream carries `todo.updated` with the
full `{todos, revision}` snapshot (`todos`: `{id, content, status, parent?}` as the Todo store keeps them), right after
the call's `tool.completed`, in both the canonical-turn and the agent paths; contents secret-redacted (the stream is
the public one); nothing for another tool, a failed write or the unused empty store. **Same name and payload as
upstream's**: the TUI gateway publishes it already on v0.22.5 (`tui_gateway.tool_progress._normalize_todo_state`,
reused here) and v0.23.0 for local viewer turns (`gateway/run_turn_progress.py`, `combined_tool_complete_callback`).
v0.23.0 still has no `todo.updated` on `/v1/runs/{id}/events`: on the move to 0.23 the patch is rebased (same few
lines), not dropped, unless upstream adds it there; the bridge reads it unchanged either way. Candidate for a small
upstream PR.

**Files.** `gateway/platforms/api_server_runs.py`; new `tests/gateway/test_api_server_runs_todo.py` (each call followed
by the whole list, the canonical path without a preview, subtasks and redaction, other tools / failed writes / the
empty store send nothing more, the legacy name).

**Tests.** The new file and the Runs API / canonical projection / model usage / todo tool suites: 119 passed.
`tests/tui_gateway`: 9 failures with and without the patch (this server's environment), 2811 passed. Checked against
a real gateway with a fake model: `todo.updated` after each of three `todo_list` calls, direct and through `tool_call`.

## 0027 — a safety-refused API turn no longer locks its conversation

**Problem.** v0.23.1 (#149708) takes a turn the provider's safety filter refused out of the model's context, owner-side
(`_hmwa_retain_content_policy_refused_turn`): the agent flushed the turn's user row at its start, and a refused turn
left in the transcript re-trips the filter on every later message. The precise target is the refused run's durable
boundary row, which the agent returns as `refused_turn_boundary_row_id`; without it the cleanup guesses the newest
user-originated turn. The gateway's TurnRunner builds its own projection of the agent's result and leaves that key
out, so the guess always runs, and an API turn's user row (every BipAgents message) is an `internal_notification`
row, which the guess skips: « rewind found none », the refused row stays, the alternation repair merges the next
message into it, and the provider refuses that one too, and every one after. Found by the release bench on a lab
place (11/11): after a refused turn, « Tu es toujours là ? » was refused as well; v0.22.5 closed the refused turn
with a `failed_turn` row instead and the next turn answered.

**What the patch does.** The TurnRunner's projection carries `refused_turn_boundary_row_id` when the agent gave one,
beside `current_turn_user_idx`: the cleanup rewinds exactly the refused run, keeps the person's message shown
(`content_refused`, compacted) and the next turn answers. Nothing changes for another result.

**Files.** `gateway/run_turn_runner.py`; new `tests/gateway/test_refused_api_turn_unlocks.py` (the projection hands
the row on; an `internal_notification` refused row is retained by its boundary, never by the guess).

**Tests.** The new file with `test_failure_writer_ownership.py`, `test_runner_compressed_receipt.py` and
`test_compression_failure_session_sync.py`: 17 passed. The agent core alone (a fake model refusing a marked message,
a real `SessionDB`) already returned the boundary and retained the turn with the series applied: the gap is only in
the gateway's projection. Candidate for a small upstream PR.

## 0028 — MCP calls carry their session to a server that asks

**Problem.** The bridge's tools are one MCP server per agent. Since 19/11 one agent runs up to three background tasks
at once beside the person's conversation; a tools/call says nothing of the conversation it comes from, so the bridge
guessed the run (« the one that called this tool last »): two tasks inside the same tool were mixed up (loop brake,
files joined to a report, Carnet line, approval cards).

**What the patch does.** A server whose config says `call_context: true` gets, in each tools/call's `_meta`, the Hermes
session the call comes from (`hermes-agent/session_id`, from the dispatcher's own `session_id`). Off by default: no
other server ever sees a session id. The bridge writes `call_context: true` in its own entry (agent_tools.rs) and,
with it, takes that session's run (runs.rs `CALL_SESSION`); without it (an older Hermes) it refuses to guess between
several runs. Tests: `tests/tools/test_mcp_call_context.py`.

## 0029 — calls to a `call_context` server go side by side per session

**Problem.** Hermes sends one tools/call at a time to each MCP server (`server._rpc_lock`). With three background tasks
beside the person's conversation (Alex, 20/11: « vraiment en parallèle »), a call waiting minutes for its person (an
approval card of the bridge's vault or pay server) held every other conversation's calls to that server, the person's
own included.

**What the patch does.** For a server whose config says `call_context: true` (0028), a tools/call that carries its
session takes `_rpc_lock.for_session(<session>)`: one call at a time per session, different sessions side by side. The
MCP SDK (2.3.0) tells requests apart by their JSON-RPC id on one connection, stdio and streamable HTTP alike
(`JSONRPCDispatcher._pending`), so no transport needs to stay serialised; the bridge's servers answer concurrently
(HTTP: one request each; bip-browser-mcp: a task per message). The server's own RPCs (tools/list, keepalive, tool
refresh, a call without a session) keep the lock exclusive: they wait for the calls in flight without holding new
sessions' calls back for up to `_RpcLock.PATIENCE_SECONDS` (30 s; then new calls wait for them, so overlapping calls
never starve them), and `locked()` stays true while any call runs (stdio
recycling and keepalive see a busy server). The elicitation callback finds its call's context by the session the
elicitation's `_meta` names (the bridge's pay server says it back, card_pay.rs `Asker`; that session has no call in
flight any more: declined), else the only call in flight; several calls and no session named: declined, never asked
in the wrong conversation. Every other server:
unchanged. Tests: `tests/tools/test_mcp_call_context_parallel.py`.

## 0030 — Bot Desktop in the sandbox: its env file allowlisted, its values kept there (retired on v0.23.5)

Retired on the move to v0.23.5 (2026-12-01): upstream's fix (#154487) is in v0.23.2 and later, the same code (this
patch's reverse applies on v0.23.5). A Hermes 0.23.1 patched with it moves on: its files are EARLIER_FIX_FILES
(installer/bipinstall/to_bipagents.py), parked, never refused nor reversed. The text below is kept for the record.

**Problem.** GHSA-p22p-9ph6-gmrh / CVE-2026-130164 (High), fixed upstream in v0.23.2 by #154487. With the terminal in a
`docker` (podman included) or `ssh` backend, `bot_desktop.placement: auto` (the default) puts the agent's screen inside
the sandbox, and the first `browser_exec` with no `browser.cdp_url` (or a `computer_use` call) starts it there, with no
`auto_start` needed. v0.23.1 then reads the screen's `env` file back from the sandbox
(`<sandbox tmp>/hermes-bot-desktop/<profile>/env`, writable by the agent's own terminal: root in the container with
`DAC_OVERRIDE`) and keeps every `KEY=VALUE` line, and merges them into the processes it starts on this machine: the
`browser_exec` harness (`browser_use_cli._base_subprocess_env` → `build_browser_env` → `desktop_env`), a host
cua-driver, local terminal children. A command run in the sandbox (prompt-injected, or a package's install script;
none of it is on Hermes' dangerous-command list) appends `LD_PRELOAD=<host path of a file it wrote in a mounted
folder>` and gets code execution as the gateway's user, outside the sandbox. Proven on the build server (20/11:
v0.23.1 with the series, rootless podman, `hermes-sandbox:desktop`, a library written into an outbox-like named volume,
its host path read from `/proc/self/mountinfo`): the library ran on the host. Reached by BipAgents where an agent has
Hermes' `browser` toolset without its own visible browser (`browser.cdp_url` + `vault_only`): a Linux install with
podman whose owner declined the visible browser (the installer's `setup_desktop`, bridge-rs/src/sandbox.rs
`desktop_in_sandbox`), an offer place without the visible browser (`mini`, under 3.5 GiB), an agent whose browser setup
failed. Not with the visible browser (0007 drops `browser_exec`; vault fills go through CDP), nor without a sandbox
(macOS, Linux without podman: the screen stays on this machine, nothing to cross).

**What the patch does.** Upstream's fix, its four commits squashed as is: only the six keys `launcher.sh` writes are
read back (`DISPLAY` a plain X display, the others printable and non-empty; any other line dropped, logged once by
name, never by value); values from a sandbox-hosted screen go only to processes run inside the sandbox
(`host_published_env()` is empty while the host-side marker routes the screen there), and host GUI children get no
display then instead of this machine's seat; the cached cua-driver keeps the sandbox screen's identity.

**Files.** `tools/bot_desktop/sandbox_host.py`, `tools/bot_desktop/runtime.py`, `tools/computer_use/cua_backend.py`,
`tools/environments/local.py`; new `tests/tools/test_bot_desktop_published_env.py` (upstream's).

**Tests.** The new file: 17 passed with the patch, 14 failed without it (the 3 that pass are the unchanged-behaviour
controls). With `tests/tools/test_bot_desktop_*.py`, `test_browser_session*.py`, `test_browser_use_cli*.py`,
`test_browser_headed_mode.py`, `test_browser_env_loopback_no_proxy.py`, `test_computer_use*.py`, `test_local*.py`:
673 passed, 29 skipped; the same 2 failures as without the patch (`test_local_persistent_shell.py`, the build server's
shell). Dropped at the move to v0.23.2 or later (upstream has it).

## 0031 — a program the sandbox's memory ceiling stopped says so

**Problem.** On a shared server the bridge gives each agent's sandbox a memory ceiling below its place's
(`--memory`/`--memory-swap`, bridge-rs/src/command_box.rs; Alex 01/12, after a drawing script filled a VPS-1's swap):
a command that outgrows it has its biggest program killed by the kernel, in the sandbox only. The model then saw
`Killed` and exit 137, nothing about memory, and tried again the same way; for `execute_code` in the remote session
kernel (the program killed is the kernel itself) the cell's result never came and Hermes waited out the whole cell
timeout before « Cell timed out ».

**What the patch does.** `DockerEnvironment.execute`: a command ending in 137 (or -9) while the container's own
`memory.events` counts one more `oom_kill` than before this environment's first command (read from inside: `cat
/sys/fs/cgroup/memory.events`, once at the first command, then only after such an exit: a stop from an earlier
environment on the same container is never put on a later `kill -9`), or after the place's own ceiling stopped a
program (the seat agent's `unstick` writes when in `/run/bipagents/stopped/<uid>.json`, root's folder, readable
by the place only), gets a note, in English for the model: stopped for memory, only it, tell the person plainly and
offer a lighter way (smaller size or resolution, fewer items at once, in parts). The remote session kernel probes
its runner's liveness every 5 s while a cell runs; a runner that died ends the cell at once with that note (or
« the kernel stopped » when no ceiling stopped it) instead of a timeout minutes later. No new text in the apps.

**Files.** `tools/environments/docker.py`, `tools/code_kernel_remote.py`; tests in `tests/tools/test_docker_environment.py`
and `tests/tools/test_code_kernel_remote.py`.

**Tests.** The 4 new tests fail without the patch and pass with it. With `test_docker_environment.py`,
`test_code_kernel_remote.py`, `test_code_execution.py`, `test_terminal_environment_recreated_notice.py`,
`test_base_environment.py`: 156 passed; the same 3 failures as without the patch (container reuse fingerprints, the
build server's environment). Measured on Debian 13 (01/12, rootless podman 5.4, kernel 6.12): a drawing script in
a sandbox with a ceiling is stopped in 3 s, the container keeps running, `oom_kill` reads 1 from inside.

## 0032 — a hub agent's background sub-agent reports back (shared `api_server` listener)

**Problem.** In the shared hub every agent is a served profile of one gateway (`gateway.multiplex_profiles`), all on
the default profile's one `api_server` listener (`/p/<agent>/`). Hermes saves their conversations as received by the
default profile's bot (`transport_profile: default`, runtime profile the agent). For a runtime other than the primary
it trusts that restored transport only where a `profile_routes` entry sends the chat to that runtime
(`gateway/authz_mixin.py` `_restored_transport_trusted`), and an `api_server` route is platform-wide: one listener
serving several agents cannot have one. So the result of a `delegate_task` an agent sent off in the background
(asynchronous on the API: `status: dispatched, mode: background`) was held for ever, « Async completion held: the
api_server bot of profile 'default' that received this chat (runtime profile '<agent>') is not connected » (lab
03/12 17:32 UTC), though the listener was up. A project agent's own space has a route since 03/12 (the bridge's
`spaces.rs` `route_own_profile`); the hub can't.

**What the patch does.** `_completion_delivery_ready`: when no adapter resolves for an `api_server` source,
`_served_api_server_listener` gives the shared listener, only when the session the completion names (its
`origin_session_id`, else the chat id: the raw API session id) is in the delegating profile's OWN store
(`gateway.wake.session_owned_by_profile`, the proof the Kanban notifier and the process wakes already use: the row in
that profile's `state.db`, stamped for it). Another profile's session, a missing row, the primary profile, a
standalone gateway, no listener: still held, nothing written. The delivery itself is unchanged: the inject path
already falls back to the shared listener for a served profile, and writes the `async_delegation_complete` row in the
delegating profile's scope (`_completion_event_scope`), so in its own store; the bridge's cronwatch.rs hands it back
as for any conversation. Upstream wording: `_names_receiving_bot` already exempts the shared-listener platforms
(`SHARED_LISTENER_MIRROR_PLATFORMS`), the delivery readiness did not.

**Safety.** A result goes only to the conversation that delegated: the profile comes from the delegating session's
saved routing, the session must be in that profile's own store, and the row is written in that store only. Two
agents' results due at the same time each land in their own conversation (test below, and the lab).

**Files.** `gateway/run_notifications.py`; new `tests/gateway/test_async_delegation_served_apiserver.py`.

**Tests.** The new file (3 tests): two served profiles' completions at once, each row only in its own store (none in
the other's or the default's); an event naming a profile for a session it does not own, or for none, stays held and
logs once; no shared listener without multiplexing or without an `api_server` adapter. The first two fail without the
patch with the lab's exact held line. `scripts/run_tests.sh -j 8 tests/gateway` on the build server (04/12), with
and without the patch: the same failures either way, none from it (`test_update_command.py` 2,
`test_update_streaming.py` 1, `test_journey_compress_restart_fifo.py` 2, `test_gateway_inline_bootstrap_identity.py`
not collected: no `scripts.build`; without the patch also `test_native_profile_registry_grant.py` 1, flaky).
Lab (04/12, GLM-5.3 Flash, the branch's bridge and patch set): a hub agent told to use `delegate_task` gets its report
in its conversation 10-50 s later and tells it (cronwatch hand-back); two hub agents delegating at the same time each
get only their own result.
On v0.23.6 (merge into 1.2.1, 08/12): the code applies with `git am --3way` (the hunks moved, the code around them
as on v0.23.1). The test's shared listener follows v0.23.6, where the delivery row goes through the adapter's
persistence store (`_ensure_store` / `_store_beside`, `gateway/wake.py` `persist_delegation_delivery`) instead of
`_ensure_session_db`: its first test failed on the store being unavailable before; its 3 tests pass.

## 0036 — a conversation's approval request carries the gate's `pattern_key`

**Problem.** Under session authority a conversation's approvals reach its client through `PendingControls.register`
(`gateway/session_pending_controls.py`), which keeps only the command, the description and the choices; the Runs API
outside a conversation sends the gate's `pattern_key` too. The key is how the bridge tells Hermes' gates apart
(bridge-rs/src/approval_level.rs: « mcp_elicitation » for the MCP trust gate, a dangerous pattern's name for a terminal
command, « plugin_rule:… »), never by the words alone (security review 26/11, E8). Without it a write on a service of
`trust: untrusted` (Notion…) read as a terminal command: asked each time, never grouped, no « Toujours » (cards
inventory D1, 30/11). Still so in v0.23.5.

**What the patch does.** `register` adds the gate's `pattern_key` (a non-empty string) to the prompt it publishes, as
the Runs API sends it; nothing else changes, and a prompt without one sends none.

**Files.** `gateway/session_pending_controls.py`; new `tests/gateway/test_approval_request_pattern_key.py` (3 tests, 2
fail without it). The bridge's side: approval_level.rs
`a_notion_write_in_a_conversation_is_told_by_the_key_hermes_patch_0036_sends` (fails when this patch is gone).
Candidate for a small upstream PR.

## 0033 — an explicit `reload-plugins` wakes the profile's parked MCP servers

**Problem.** A profile just made (a new agent, or a spare the bridge gives to the person: agents_admin.rs) connects
its MCP servers before the bridge knows its key: refused three times (401 « unknown agent »), parked. v0.23.1 woke a
parked server on every discovery, so the bridge's `reload-plugins` brought the new agent's tools at once (a spare
taken in 0.4 s on a lab place, 01/12). v0.23.5 wakes one once per park streak (`_select_new_servers`,
official-plugins#401: no respawn loop of a broken child on every cron tick): after one failed revival it stays parked
under its backoff, so the bridge never saw the new agent list its tools within its 20 s, restarted the hub's whole
gateway, and an agent's creation took 21-23 s.

**What the patch does.** `reload-plugins` (gateway/run_plugin_rewire.py `_reconcile_plugin_mcp_servers`), after its
reconcile, wakes the profile's parked servers whatever their streak (`tools/mcp_tool_discovery.py
wake_parked_servers`: streak counters reset, reconnect signalled; the rebuilt transport reads its entry from
config.yaml again). An OAuth park still waits for a re-authorization; other profiles' servers and connected ones are
left alone. Only on that explicit verb: discovery's own ticks keep upstream's rule.

**Files.** `tools/mcp_tool_discovery.py`, `gateway/run_plugin_rewire.py`; new
`tests/tools/test_mcp_reload_wakes_parked.py` (2 tests, both fail without it).

## 0034 — the in-tree plugin catalog parsed once per process (retired on v0.23.6)

Retired on the move to v0.23.6 (09/12): upstream parses each catalog file once per process itself (08a4df96e2, then
d65ce2b785 and 82bd558cb1: keyed on `utils.file_cache_version`, so a same-size edit inside one timestamp tick is read
again; every caller gets its own deep copy; concurrent readers parse once). On top of it, 0034's cache (path, mtime,
size; one shared entry object) broke two of upstream's tests in `tests/hermes_cli/test_plugin_catalog_parse_once.py`:
a caller's change to an entry leaked into the next read, and a same-tick same-size edit was not seen. Measured on the
Mac (in-tree catalog, 2,787 files): v0.23.6 alone 2,116 ms the first read, ~100 ms the next ones (0034 on top: ~25-45 ms).
0034 never shipped (v0.23.5 only), so no install carries its file changed. The section below is history.

**Problem.** v0.23.5's catalog-platform recovery (`hermes_cli/catalog_platforms.py`, new since v0.23.1) runs for a
served profile at every gateway start and at every rescan after its `.env` or `config.yaml` changed (its settings
fingerprint). Each run read the whole in-tree catalog (`plugin-catalog/`, ~2,700 YAML files) through the pure-Python
parser. Measured on a lab place (03/12, a timing probe around each rescan step): a rescan took **1,450 ms**, of which
`recover_left_core_in` 1,427 ms, all of it the catalog parse (cProfile); on v0.23.1 the whole rescan took ~25 ms. The
rescans run one after another under the gateway's one reconcile lock: the bridge writing one setting into 40 profiles
held it ~80 s (02/12), and each gateway start spent ~1.1-1.7 s per profile there.

**What the patch does.** `load_catalog` keeps each file's parsed entry per process, keyed by its path, mtime and size
(`_catalog_file_entry`): an edited, added or removed file is seen at the next call; an unreadable one is not kept
(tried and warned again). Measured after: a rescan ~170 ms, a gateway start ~0.2-0.4 s per profile. What is left
(~150 ms) is the profile's `config.yaml` read again ~24 times by the left-core and catalog checks.

**Files.** `hermes_cli/plugin_catalog.py`; new `tests/hermes_cli/test_plugin_catalog_read_once.py` (3 tests; the
« parsed once » one fails without it).

## 0035 — a deferred tool the conversation called by its name stays in the request

**Problem.** The tool search defers tools by kind, not by use. After a restart, or once enough tools are loaded, a tool
the model has been calling directly can leave the request for the `tool_search` listing; the history still shows those
direct calls, and models follow the history: they call it again by name, in their own format. A server only turns into
`tool_calls` the tools of the request, so the call comes back as text and the turn ends empty (GLM-5.3-Flash on a custom
server, 07/12; DeepSeek before it: 0010). Upstream's « Tools already in your tool list need no search » (description)
and `_route_deferred_call` (a real `tool_call` to a deferred tool by its name) do not help when the server never makes it
a call.

**What the patch does.** Each request also carries the raw definitions of the deferred tools the conversation called
by name (assistant `tool_calls` in the request's messages, the three bridge tools aside), at the tail of the tool list:
what was already sent keeps its bytes. Only those: tools reached through `tool_call` stay deferred (the history shows
`tool_call`, which the request has), and a conversation that never called a deferred tool by name is unchanged, so the
token cost is the few schemas of tools the model is known to use, and the prefix cache of the other conversations is
untouched. Only names in the session's deferred scope (`_tool_search_scoped_names`) are added. The call is dispatched
through `tool_call` (`_route_deferred_call`). Logged once per change: « Deferred tools the conversation called by name
kept in the request: […] ». Depends on 0010's `deferred_tool_defs`.

**Files.** `agent/called_tools_kept.py` (new), `agent/turn_api_request.py` (one line before 0010's one-shot tools);
`tests/agent/test_called_tools_kept.py` (new, 4 tests).

## Moving to v0.23.6 (2026-12-07)

The series rebased from v0.23.5 (`a428f5344f`) on v0.23.6 (`a6d60eda2a`, 2026-12-02), branch `bip/patches-v0.23.6`
(`git rebase --onto v0.23.6 v0.23.5`), the installer pins v0.23.6. The work and its checks: BipAgents-reprise
`passation-pro/briefs/hermes-0.23.6.md`. v0.23.6 moves many modules (old paths kept as import shims, some removed):
`model_tools.py` → `tools/schemas.py` + `tools/calls.py`, `toolsets.py` → `tools/toolsets.py`, `tools/tool_search.py` →
`tools/deferral.py`, `tools/mcp_tool*.py` → `tools/mcp/`, `tools/environments/` → `terminal_backends/`,
`tools/bot_mode_*` → `bots/` and `tools/message_agent_tool.py`, `tools/mcp_tool_agent.py` → `agent/tool_snapshot.py`,
`tools/browser_*` → `browser/`, `tools/approval*` → `approval/`. A moved module without a shim raises « has moved » at
import: inside a `try` that is silent, so every import the series adds was checked against the tree.

| Patch | On v0.23.6 |
|---|---|
| 0011, 0017, 0018, 0020, 0021, 0024, 0025, 0026, 0027, 0028, 0036 | apply as is (0018: `guest_turn.py` reads `tools.schemas`; tests patch `tools.calls` / `tools.schemas`) |
| 0005 | its supervisor and sessions from `browser.supervisor`, `browser.session`, `browser.session_cdp`; tests follow |
| 0007 | moved to `tools/toolsets.py` (`_select_tool_names`) |
| 0008 | moved to `terminal_backends/environment.py` |
| 0009 | moved to `tools/deferral.py` |
| 0010 | trivial (`_handoff_echo_retried` beside our flags); **new**: all tools after a markup-only reply (above) |
| 0013, 0028, 0029, 0033 | on `tools/mcp/` (handlers, client, registration, discovery, scope); their tests moved to `tests/tools/mcp/` |
| 0015 | applies |
| 0016 | moved to `tools/message_agent_tool.py` and `agent/tool_snapshot.py` |
| 0022 | moved to `tools/schemas.py` and `agent/tool_snapshot.py` |
| 0023 | `scan_for_threats` from `approval.threat_patterns` (silent « has moved » otherwise: no memory turn note) |
| 0031 | on `terminal_backends/docker.py` |
| 0033 | v0.23.6 parks a server whose credentials were refused (`_header_auth_park`) and skips its self-probe while they are unchanged; an explicit wake still reconnects it, so 0033 is unchanged |
| 0035 | **new** (above) |
| 0011 | upstream's new `test_fireworks_profile.py` used a GLM model for Fireworks' thinking-off wire shape: its cases moved to a non-GLM model, one case added for GLM's floor (0011's section) |
| 0034 catalog parsed once | **retired** (09/12): upstream's own parse cache (above, in 0034's section) |
| 0024 | the turn's own refusal notes (`closed_tools_notes`, 1.2.1: `delegate_task` while a new agent is set up) taken from 1.2.1 as is |
| 0032 served delegation | from 1.2.1 (made on v0.23.1 on 04/12, after this branch left): `git am --3way`; its test's listener reads v0.23.6's store (above) |
| 0036 | the approval request's `pattern_key`, 0032 on the v0.23.5 branch: renumbered at the merge into 1.2.1, where 0032 is the served delegation (shipped in 1.2) |

Sandbox containers: names and labels unchanged (`hermes-<8 hex>`, `hermes-handback-<12 hex>-<8 hex>`, now in
`terminal_backends/docker.py` and `docker_ownership.py`): `OUR_CONTAINERS` (installer/cloud/place_check.py) still fits.
**Hermes suites (09/12, Mac, Python 3.14.10, `run_tests_parallel.py` default discovery, temp HOME, keyring `fail`
backend).** v0.23.1 + its series: 7,448 files, 74,024 passed, 70 files failing; v0.23.6 bare: 8,857 files, 97,287
passed, 78 failing; v0.23.6 + this series: 8,880 files, 97,437 passed, 81 failing. The 3 files failing only with the
series, each run alone twice with and without it: `test_clarify_lock_owner.py` (passes alone: load), `pm/test_worker.py`
(fails without the series too), `test_fireworks_profile.py` (0011, above). The 13 files left open on 08/12 (aibox under
load): 12 pass alone with and without the series; `test_plugin_catalog_parse_once.py` was 0034 (retired). On Linux,
`test_journey_compress_restart_fifo.py` still fails with the series (0015's fixture shift, its section) and
`test_docker_environment.py` fails 3 tests without it too.

Config stamp: v0.23.6 writes 56 (55: Labs platforms leaving core, 56: a retired MoA Codex model); a wave going back stamps
down as for v0.23.5.

## 0037 — optional reference-manual skills exempted from mandatory `skill_view`

**Problem.** Hermes' `## Skills` prompt instructs the model that it *MUST* load any skill matching the task. Reference-manual skills such as `visible-browser` hold rules for edge cases (vault logins, payments, captchas) while basic browsing (`navigate`, `take_screenshot`, `click_element`) works directly from the tool schemas. Forcing `skill_view` on basic browsing tasks adds an entire model round-trip (~2–3 s) and ~3.9k extra input tokens on every subsequent call in the turn.

**Number.** Made as 0033 on the v0.23.1 series (speed-combined, 07/12); renumbered 0037 at the v0.23.6 merge, where
0033 is the parked MCP servers' wake. On v0.23.6 it applies with `git am --3way` as is (checked: the `[optional]` tag
and the note are in the rendered skills index).

**What the patch does.** Skills declaring `metadata.hermes.optional: true` in their frontmatter are tagged `[optional]` in the rendered skills index (`agent/prompt_builder.py`), and a one-line note exempts `[optional]` skills from mandatory loading on basic tasks so the model only loads them when their description indicates an edge case applies.

**Files.** `agent/prompt_builder.py`.

