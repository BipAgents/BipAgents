use super::*;

fn clock_for(fields: Value) -> Result<HermesClock, &'static str> {
    let mut row = json!({"prompt": "check", "schedule": {"kind": "interval", "minutes": 5}});
    row.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
    hermes_clock(row.as_object().unwrap(), 100.0, Tz::UTC)
}

#[test]
fn stored_counts_preserve_only_the_remaining_budget() {
    for (fields, expected) in [
        (json!({}), None),
        (json!({"state": "active", "repeat": null}), None),
        (json!({"repeat": {"times": null, "completed": 9}}), None),
        (json!({"repeat": {"times": 5, "completed": 4}}), Some(1)),
        (json!({"repeat": {"times": 4294967296_u64, "completed": 1}}), Some(u32::MAX)),
        (json!({"repeat": {"times": u64::MAX, "completed": u64::MAX - 2}}), Some(2)),
    ] {
        let Ok(HermesClock::Ready { enabled: true, repeat, next_run: Some(at), .. }) = clock_for(fields)
        else { panic!("expected an active interval") };
        assert_eq!((repeat, at), (expected, 400.0));
    }
}

#[test]
fn exhausted_partial_and_mistyped_counters_never_become_unlimited() {
    for repeat in [
        json!(false), json!(1), json!("forever"), json!([]), json!({}),
        json!({"completed": 2}), json!({"times": 2}),
        json!({"times": 0, "completed": 0}), json!({"times": 3, "completed": 3}),
        json!({"times": 2, "completed": 3}), json!({"times": 4294967296_u64, "completed": 0}),
    ] {
        assert!(clock_for(json!({"repeat": repeat})).is_err(), "{repeat}");
    }
    for bad in [json!(-1), json!(1.0), json!("2"), json!(true), json!([]), json!({})] {
        assert!(clock_for(json!({"repeat": {"times": bad, "completed": 0}})).is_err());
        assert!(clock_for(json!({"repeat": {"times": 3, "completed": bad}})).is_err());
        assert!(clock_for(json!({"repeat": {"times": null, "completed": bad}})).is_err());
    }
    assert!(clock_for(json!({"repeat": {"times": 2, "completed": null}})).is_err());
}

#[test]
fn a_terminal_record_is_not_a_resumable_pause() {
    let once = json!({"kind": "once", "run_at": "1970-01-01T00:00:10Z"});
    let spent = json!({"times": 1, "completed": 1});
    assert!(matches!(clock_for(json!({"enabled": false, "state": "completed", "next_run_at": null,
        "schedule": once, "repeat": spent})), Ok(HermesClock::Archived)));
    assert!(matches!(clock_for(json!({"enabled": false, "state": "paused", "next_run_at": null,
        "repeat": {"times": 3, "completed": 1}})),
        Ok(HermesClock::Ready { enabled: false, next_run: None, repeat: Some(2), .. })));
    assert!(clock_for(json!({"enabled": false, "state": "paused", "repeat": spent})).is_err());
    assert!(clock_for(json!({"enabled": true, "state": "completed"})).is_err());
    assert!(clock_for(json!({"schedule": once})).is_err());
    assert!(clock_for(json!({"schedule": "2099-01-01T00:00:00Z",
        "repeat": {"times": 2, "completed": 1}})).is_err());
}

#[test]
fn ambiguous_or_unusable_clocks_are_deferred_before_staging() {
    for fields in [
        json!({"enabled": 1}), json!({"state": false}), json!({"state": "running"}),
        json!({"state": "error"}), json!({"paused_at": "1970-01-01T00:00:10Z"}),
        json!({"run_claim": {}}), json!({"fire_claim": {}}), json!({"live_execution": {}}),
        json!({"prompt": "  "}), json!({"prompt": null}), json!({"next_run_at": null}),
        json!({"next_run_at": 1}), json!({"next_run_at": "bad date"}),
        json!({"script": "report.py"}), json!({"monitor_url": "example"}), json!({"no_agent": true}),
        json!({"schedule": null}), json!({"schedule": {"kind": "interval", "minutes": 0}}),
        json!({"schedule": {"kind": "cron", "expr": "* * * * * *"}}),
        json!({"schedule": {"kind": "once", "run_at": "invalid"}}),
    ] {
        assert!(clock_for(fields.clone()).is_err(), "{fields}");
    }
}
