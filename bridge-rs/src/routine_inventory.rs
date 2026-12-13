// Only the three migration reads need this proof. Keep the general Hermes
// client (including its public routines method) on its existing contract.
use std::collections::HashSet;
use std::time::Duration;

use serde::de::{Deserialize, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::Value;

use super::{AgentConfig, AppState, Dict};
use crate::hermes::HermesClient;

// Walk the wire representation before Value can discard repeated members.
// Compare decoded keys, scoped to one object, even inside unknown job fields.
struct UniqueKeys;

impl<'de> Deserialize<'de> for UniqueKeys {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(UniqueKeys)
    }
}

impl<'de> Visitor<'de> for UniqueKeys {
    type Value = Self;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JSON with unique object keys")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self, M::Error> {
        let mut keys = HashSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !keys.insert(key) {
                return Err(M::Error::custom("duplicate inventory key"));
            }
            map.next_value::<Self>()?;
        }
        Ok(self)
    }

    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Self, S::Error> {
        while seq.next_element::<Self>()?.is_some() {}
        Ok(self)
    }

    fn visit_unit<E: Error>(self) -> Result<Self, E> { Ok(self) }
    fn visit_bool<E: Error>(self, _: bool) -> Result<Self, E> { Ok(self) }
    fn visit_i64<E: Error>(self, _: i64) -> Result<Self, E> { Ok(self) }
    fn visit_u64<E: Error>(self, _: u64) -> Result<Self, E> { Ok(self) }
    fn visit_f64<E: Error>(self, _: f64) -> Result<Self, E> { Ok(self) }
    fn visit_str<E: Error>(self, _: &str) -> Result<Self, E> { Ok(self) }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Phase {
    Discovery,
    Recheck,
    Confirmation,
}

fn decode(phase: Phase, status: u16, body: &[u8]) -> Option<Value> {
    match status {
        200 => {
            serde_json::from_slice::<UniqueKeys>(body).ok()?;
            serde_json::from_slice(body).ok()
        }
        // Older Hermes has no jobs route. A transient 404 here can also end
        // discovery, but cannot authorize a DELETE or confirm one.
        404 if phase == Phase::Discovery => Some(Value::Array(Vec::new())),
        _ => None,
    }
}

async fn read(state: &AppState, agent: &AgentConfig, phase: Phase) -> Option<Value> {
    if state.hermes.is_rust_agent(agent) {
        // Preserve the native discovery result. Never use it as remote proof.
        return (phase == Phase::Discovery).then(|| Value::Array(Vec::new()));
    }
    if phase != Phase::Confirmation {
        crate::cloud_setup::wait_ready(&agent.name).await;
        if state.hermes.is_rust_agent(agent) {
            return None;
        }
    }
    let response = state.hermes.client.get(format!("{}/api/jobs", agent.hermes_url))
        .query(&[("include_disabled", "true")])
        .bearer_auth(&agent.hermes_key)
        .header("Accept", "application/json")
        .timeout(Duration::from_secs(15))
        .send().await.ok()?;
    let status = response.status().as_u16();
    let body = response.bytes().await.ok()?;
    decode(phase, status, &body)
}

pub(super) async fn jobs(state: &AppState, agent: &AgentConfig, phase: Phase) -> Option<Vec<Dict>> {
    let data = read(state, agent, phase).await?;
    HermesClient::routine_rows(&data)?.iter().map(|row| row.as_object().cloned()).collect()
}

pub(super) async fn removed_from_hermes(state: &AppState, agent: &AgentConfig, id: &str) -> Option<bool> {
    let data = read(state, agent, Phase::Confirmation).await?;
    Some(super::job_absent(&data, id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use Phase::{Confirmation, Discovery, Recheck};

    #[test]
    fn only_discovery_allows_a_missing_route() {
        for phase in [Discovery, Recheck, Confirmation] {
            for status in [201, 202, 204, 206, 304, 401, 403, 429, 500, 503] {
                assert!(decode(phase, status, br#"{"jobs":[]}"#).is_none());
            }
            assert_eq!(decode(phase, 404, b"no route").is_some(), phase == Discovery);
            assert!(decode(phase, 200, b"[] []").is_none());
            assert!(decode(phase, 200, b"[{\"id\":\"\xff\"}]").is_none());
        }
    }

    #[test]
    fn duplicate_members_would_otherwise_look_like_valid_inventories() {
        for raw in [
            r#"{"jobs":[{"id":"live"}],"jobs":[]}"#,
            r#"{"items":[],"it\u0065ms":[]}"#,
            r#"{"data":[],"data":[]}"#,
            r#"{"jobs":[],"ok":false,"ok":true}"#,
            r#"{"jobs":[],"has_more":true,"has_more":false}"#,
            r#"{"jobs":[],"total":1,"total":0}"#,
            r#"[{"id":"live","\u0069d":"other"}]"#,
            r#"{"jobs":[{"id":"one","id":"one"}]}"#,
            r#"{"jobs":[{"id":"one","prompt":"a","prompt":"b"}]}"#,
            r#"[{"id":"one","schedule":{"minutes":1,"minutes":2}}]"#,
            r#"[{"id":"one","repeat":{"completed":1,"completed":0}}]"#,
            r#"[{"id":"one","extra":[{"k":null,"k":false}]}]"#,
        ] {
            let lossy: Value = serde_json::from_str(raw).unwrap();
            assert!(HermesClient::routine_rows(&lossy).is_some());
            for phase in [Discovery, Recheck, Confirmation] {
                assert!(decode(phase, 200, raw.as_bytes()).is_none(), "{raw}");
            }
        }
    }

    #[test]
    fn sibling_objects_keep_independent_keys_and_the_original_source_stamp_input() {
        for raw in [
            r#"[{"id":"a"},{"id":"b"}]"#,
            r#"{"jobs":[{"id":"a","enabled":false,"origin":{"id":"b"}}],"count":1}"#,
            r#"{"items":[{"id":"a","x":[null,true,-1,1.25,18446744073709551615]}]}"#,
            r#"{"data":[],"object":"list","ok":true,"has_more":false,"total":0}"#,
        ] {
            let expected: Value = serde_json::from_str(raw).unwrap();
            for phase in [Discovery, Recheck, Confirmation] {
                let data = decode(phase, 200, raw.as_bytes()).unwrap();
                assert!(HermesClient::routine_rows(&data).is_some());
                assert_eq!(data.to_string(), expected.to_string());
            }
        }
    }
}
