//! Regression tests adapted from the independent synthetic group review.
//! Keep the reference derivation independent of the client implementation.
use super::*;
use ed25519_dalek::Signer;

const N2: &str = "www.example.org www.example.org /s q";

fn lab_with(keys: Vec<SigningKey>, policy: Policy) -> Lab {
    let mut server = Coordinator::default();
    let clients = keys.into_iter().map(|k| (tempfile::tempdir().unwrap(), k)).collect::<Vec<_>>();
    let ids = clients.iter().map(|(_, k)| k.verifying_key().to_bytes()).collect::<Vec<_>>();
    let issuer = SigningKey::generate(&mut OsRng);
    let initial = Directory::signed(1, policy.version, ids, &issuer);
    for (dir, key) in &clients {
        server.enroll(key.verifying_key().to_bytes(), 1);
        enable(dir.path(), true).unwrap();
        remember(dir.path(), 1, &initial, &issuer.verifying_key()).unwrap();
    }
    Lab { server, issuer, clients, policy }
}
pub(super) fn lab_n(n: usize, policy: Policy) -> Lab {
    lab_with((0..n).map(|_| SigningKey::generate(&mut OsRng)).collect(), policy)
}
fn xor(into: &mut [u8], other: &[u8]) {
    for (a, b) in into.iter_mut().zip(other) {
        *a ^= b
    }
}
fn empty_cells(block: &[u8]) -> usize {
    block.as_chunks::<WIDTH>().0.iter().filter(|c| c.iter().all(|b| *b == 0)).count()
}
/// A roster signed by `issuer` without the coordinator's own checks: what a dishonest guichet can hand out.
fn forged(day: Day, policy: &Policy, mut members: Vec<Member>, issuer: &SigningKey) -> Roster {
    members.sort_by_key(|m| m.identity);
    let directory = Directory::signed(31, policy.version, members.iter().map(|m| m.identity).collect(), issuer).into();
    let mut roster = Roster { day, policy: policy.fingerprint(), directory, members, signature: issuer.sign(b"") };
    roster.signature = issuer.sign(&roster.id());
    roster
}
fn spec_mask(secret: &ReusableSecret, own: Key, peer: Key, roster: &Roster) -> Vec<u8> {
    let shared = secret.diffie_hellman(&PublicKey::from(peer));
    let info = [b"Bip/site-mix/pair".as_slice(), &own.min(peer), &own.max(peer)].concat();
    let mut key = [0u8; 32];
    Hkdf::<Sha256>::new(Some(&roster.id()), shared.as_bytes()).expand(&info, &mut key).unwrap();
    let mut out = vec![0u8; SIZE];
    ChaCha20::new((&key).into(), &[0u8; 12].into()).apply_keystream(&mut out);
    out
}
type Out = Option<BTreeSet<(String, bool)>>;
/// One full round where every block may be altered by its (dishonest) sender before signing.
fn run(
    lab: &mut Lab,
    day: Day,
    slots: impl Fn(usize) -> Option<usize>,
    tamper: impl Fn(usize, &mut Vec<u8>),
) -> Result<Out> {
    let (mut round, parts) = lab.start(day)?;
    let roster = round.roster().clone();
    for (i, p) in parts.into_iter().enumerate() {
        let mut s = lab.block(p, i, &roster, slots(i))?;
        tamper(i, &mut s.block);
        round.receive(Submission::sign(&lab.clients[i].1, roster.id(), s.block))?;
    }
    Ok(round.close())
}
fn put(block: &mut [u8], slot: usize, cell: &[u8]) {
    xor(&mut block[slot * WIDTH..][..WIDTH], cell)
}

#[test]
fn a1_masks_cancel_exactly_and_partial_sums_stay_masked() -> Result<()> {
    for n in [8usize, 16, 32] {
        let mut lab = lab_n(n, Policy::synthetic(OTHER)?);
        queue(lab.clients[0].0.path(), NOTE, false)?;
        let (round, participants) = lab.start(31)?;
        let roster = round.roster().clone();
        let mut total = vec![0u8; SIZE];
        let mut blocks = Vec::new();
        for (i, p) in participants.into_iter().enumerate() {
            let s = lab.block(p, i, &roster, (i == 0).then_some(5))?;
            assert_eq!(empty_cells(&s.block), 0, "a single block shows an empty cell");
            xor(&mut total, &s.block);
            blocks.push(s.block);
        }
        let cell = lab.policy.cell(NOTE, false).unwrap();
        assert_eq!(&total[5 * WIDTH..6 * WIDTH], cell);
        total[5 * WIDTH..6 * WIDTH].fill(0);
        assert!(total.iter().all(|b| *b == 0), "masks do not cancel at n={n}");
        let mut partial = vec![0u8; SIZE];
        for b in &blocks[..n - 1] {
            xor(&mut partial, b)
        }
        assert_eq!(empty_cells(&partial), 0, "a sum missing one block shows an empty cell");
        assert_ne!(&partial[5 * WIDTH..6 * WIDTH], cell);
        assert_ne!(&blocks[0][5 * WIDTH..6 * WIDTH], cell);
    }
    Ok(())
}

#[test]
fn a2_block_is_the_xor_of_the_documented_pair_masks_all_distinct() -> Result<()> {
    let mut lab = lab_n(16, Policy::synthetic(OTHER)?);
    let (round, participants) = lab.start(31)?;
    let roster = round.roster().clone();
    let secrets = participants.iter().map(|p| (&*p.private, p.member.ephemeral)).collect::<Vec<_>>();
    let mut expected = Vec::new();
    let mut seen = BTreeSet::new();
    for (i, _) in participants.iter().enumerate() {
        let mut expect = vec![0u8; SIZE];
        for (j, (_, peer)) in secrets.iter().enumerate() {
            if i == j {
                continue;
            }
            let m = spec_mask(secrets[i].0, secrets[i].1, *peer, &roster);
            assert_eq!(m, spec_mask(secrets[j].0, *peer, secrets[i].1, &roster));
            seen.insert(m[..64].to_vec());
            xor(&mut expect, &m);
        }
        expected.push(expect);
    }
    for (i, p) in participants.into_iter().enumerate() {
        assert_eq!(lab.block(p, i, &roster, None)?.block, expected[i]);
    }
    assert_eq!(seen.len(), 120, "a mask is shared by more than one pair");
    Ok(())
}

#[test]
fn a3_forced_reuse_of_round_keys_never_reuses_a_mask() -> Result<()> {
    let keys: Vec<SigningKey> = (0..8).map(|_| SigningKey::generate(&mut OsRng)).collect();
    let secrets: Vec<ReusableSecret> = (0..8).map(|_| ReusableSecret::random_from_rng(OsRng)).collect();
    let mut all = Vec::new();
    // Same identities and same round keys three times: day 31 list P1, day 31 list P2, day 32 list P1.
    let mut a = lab_with(keys.clone(), Policy::synthetic(OTHER)?);
    let mut b = lab_with(keys.clone(), Policy::synthetic("")?);
    for (first, day) in [(true, 31), (false, 31), (true, 32)] {
        let lab: &mut Lab = if first { &mut a } else { &mut b };
        let parts: Vec<Participant> = lab
            .clients
            .iter()
            .zip(&secrets)
            .map(|((_, key), s)| Participant {
                private: Box::new(s.clone()),
                member: Member::signed(day, &lab.policy, key, PublicKey::from(s).to_bytes()),
            })
            .collect();
        let round = lab.server.open(day, &lab.policy, parts.iter().map(|p| p.member.clone()).collect(), &lab.issuer)?;
        let roster = round.roster().clone();
        let mut blocks = Vec::new();
        for (i, p) in parts.into_iter().enumerate() {
            blocks.push(lab.block(p, i, &roster, None)?.block);
        }
        all.push(blocks);
    }
    for (x, y) in [(0, 1), (0, 2), (1, 2)] {
        assert_eq!((all[x].len(), all[y].len()), (8, 8));
        for (left, right) in all[x].iter().zip(&all[y]) {
            let mut d = left.clone();
            xor(&mut d, right);
            assert_eq!(empty_cells(&d), 0, "keystream reused between rounds {x} and {y}");
        }
    }
    Ok(())
}

#[test]
fn a4_place_refuses_every_forged_roster_and_consumes_nothing() -> Result<()> {
    let mut lab = lab_n(16, Policy::synthetic(OTHER)?);
    let dir = lab.clients[0].0.path().to_owned();
    queue(&dir, NOTE, false)?;
    let evil = ReusableSecret::random_from_rng(OsRng);
    let evil_pub = PublicKey::from(&evil).to_bytes();
    let stranger = SigningKey::generate(&mut OsRng);
    let recent = SigningKey::generate(&mut OsRng);
    remember(
        &dir,
        20,
        &Directory::signed(20, lab.policy.version, vec![recent.verifying_key().to_bytes()], &lab.issuer),
        &lab.issuer.verifying_key(),
    )?;
    let other_issuer = SigningKey::generate(&mut OsRng);
    let mut p = [255u8; 32];
    p[0] = 237;
    p[31] = 127;
    let hex32 = |s: &str| -> Key { hex::decode(s).unwrap().try_into().unwrap() };
    let mut weak: Vec<(String, Key)> = vec![
        ("zero".into(), [0; 32]),
        ("one".into(), hex32("0100000000000000000000000000000000000000000000000000000000000000")),
        ("order8-a".into(), hex32("e0eb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b800")),
        ("order8-b".into(), hex32("5f9c95bca3508c24b1d0b1559c83ef5b04445cc4581c8e86d8224eddd09f1157")),
        ("p-1".into(), hex32("ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f")),
        ("p".into(), p),
        ("p+1".into(), hex32("eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f")),
    ];
    for (name, key) in weak.clone() {
        let mut high = key;
        high[31] |= 128;
        weak.push((format!("{name}+2^255"), high));
    }
    let cases = 13 + weak.len();

    for case in 0..cases {
        let mut parts = lab.members(31);
        let own = parts.remove(0);
        let mut members: Vec<Member> =
            std::iter::once(own.member.clone()).chain(parts.iter().map(|p| p.member.clone())).collect();
        let policy = lab.policy.clone();
        let mut issuer = &lab.issuer;
        let mut day = 31;
        let mut list = policy.clone();
        let name = match case {
            0 => {
                issuer = &other_issuer;
                "roster signed by another key".to_string()
            }
            1 => {
                members[3].ephemeral = evil_pub;
                "round key of an honest place replaced by the guichet".into()
            }
            2 => {
                members.push(Member::signed(31, &policy, &stranger, evil_pub));
                "member this place never saw".into()
            }
            3 => {
                members.push(Member::signed(31, &policy, &recent, evil_pub));
                "member this place saw 11 days ago".into()
            }
            4 => {
                members.truncate(7);
                "seven members".into()
            }
            5 => {
                for _ in 0..17 {
                    members.push(Member::signed(
                        31,
                        &policy,
                        &SigningKey::generate(&mut OsRng),
                        PublicKey::from(&ReusableSecret::random_from_rng(OsRng)).to_bytes(),
                    ));
                }
                "thirty-three members".into()
            }
            6 => {
                members[4] = Member::signed(31, &policy, &lab.clients[4].1, members[5].ephemeral);
                "two members announce the same round key".into()
            }
            7 => {
                let mut high = members[5].ephemeral;
                high[31] |= 128;
                members[4] = Member::signed(31, &policy, &lab.clients[4].1, high);
                "same round key under a second encoding".into()
            }
            8 => {
                day = 32;
                "roster of another day".into()
            }
            9 => {
                members[0] = Member::signed(31, &policy, &lab.clients[0].1, evil_pub);
                "own round key replaced".into()
            }
            10 => {
                list.published.clear();
                "roster built on another published list".into()
            }
            11 => {
                list.sites.push("www.example.net".into());
                "roster built on another site list".into()
            }
            12 => {
                members.remove(0);
                "roster without this place".into()
            }
            n => {
                let (name, key) = &weak[n - 13];
                members[4] = Member::signed(31, &policy, &lab.clients[4].1, *key);
                format!("weak round key {name}")
            }
        };
        if case == 10 || case == 11 {
            // the other places (and the guichet) agree on another list: their announcements are signed for it
            members = lab
                .clients
                .iter()
                .map(|(_, k)| {
                    Member::signed(31, &list, k, PublicKey::from(&ReusableSecret::random_from_rng(OsRng)).to_bytes())
                })
                .collect();
            members[0] = Member::signed(31, &list, &lab.clients[0].1, own.member.ephemeral);
        }
        let mut roster = forged(day, &list, members, &lab.issuer);
        roster.signature = issuer.sign(&roster.id());
        let before = fs::read(dir.join("group-test.json"))?;
        let result =
            own.prepare(&dir, 31, &lab.policy, &lab.clients[0].1, &lab.issuer.verifying_key(), &roster, Some(3));
        match result {
            Ok(_) => panic!("ACCEPTED: {name}"),
            Err(e) => match case {
                2 | 3 => assert_eq!(e.to_string(), "unknown or recent member"),
                4 | 5 => assert_eq!(e.to_string(), "wrong group size"),
                6 => assert_eq!(e.to_string(), "duplicate key"),
                7 | 13.. => assert_eq!(e.to_string(), "invalid X25519 key"),
                8 | 10 | 11 => assert_eq!(e.to_string(), "wrong round"),
                9 => assert_eq!(e.to_string(), "missing own key"),
                _ => {}
            },
        }
        assert_eq!(before, fs::read(dir.join("group-test.json"))?, "{name}: journal changed");
    }

    // Nothing was consumed: a clean round the same day still carries the note.
    let out = run(&mut lab, 31, |i| (i == 0).then_some(3), |_, _| {})?;
    assert_eq!(out.unwrap(), BTreeSet::from([(NOTE.to_string(), false)]));
    Ok(())
}

#[test]
fn a5_guichet_refuses_old_foreign_and_forged_blocks() -> Result<()> {
    let mut lab = lab_n(16, Policy::synthetic(OTHER)?);
    let (old_round, old_parts) = lab.start(31)?;
    let old_roster = old_round.roster().clone();
    let mut old_blocks = Vec::new();
    for (i, p) in old_parts.into_iter().enumerate() {
        old_blocks.push(lab.block(p, i, &old_roster, None)?);
    }
    let (mut round, parts) = lab.start(32)?;
    let roster = round.roster().clone();
    assert!(round.receive(old_blocks.remove(0)).is_err(), "yesterday's block accepted");
    let stranger = SigningKey::generate(&mut OsRng);
    assert!(round.receive(Submission::sign(&stranger, roster.id(), vec![0; SIZE])).is_err(), "non-member accepted");
    let mut fake = Submission::sign(&stranger, roster.id(), vec![0; SIZE]);
    fake.identity = lab.clients[0].1.verifying_key().to_bytes();
    assert!(round.receive(fake).is_err(), "forged signature accepted");
    let mut swapped = Submission::sign(&lab.clients[1].1, roster.id(), vec![0; SIZE]);
    swapped.block[0] ^= 1;
    assert!(round.receive(swapped).is_err(), "altered block accepted");
    // none of the refusals used up a member's single block
    for (i, p) in parts.into_iter().enumerate() {
        round.receive(lab.block(p, i, &roster, None)?)?;
    }
    assert!(round.close().unwrap().is_empty());
    Ok(())
}

#[test]
fn a6_what_a_dishonest_member_can_do() -> Result<()> {
    let mut lab = lab_n(16, Policy::synthetic(OTHER)?);
    let policy = lab.policy.clone();
    let cell = |line: &str, broken: bool| policy.cell(line, broken).unwrap();
    let note = |line: &str, broken: bool| (line.to_string(), broken);
    // 1. inject: accepted (the bench must filter)
    let out = run(
        &mut lab,
        31,
        |_| None,
        |i, b| {
            if i == 5 {
                put(b, 9, &cell(N2, false));
                put(b, 10, &cell(OTHER, true));
            }
        },
    )?;
    assert_eq!(out.unwrap(), BTreeSet::from([note(N2, false), note(OTHER, true)]));
    // 2. substitute an honest note when its cell is known: the 7-byte check authenticates nothing
    queue(lab.clients[0].0.path(), NOTE, false)?;
    let out = run(
        &mut lab,
        32,
        |i| (i == 0).then_some(7),
        |i, b| {
            if i == 5 {
                let mut delta = cell(NOTE, false);
                xor(&mut delta, &cell(N2, false));
                put(b, 7, &delta);
            }
        },
    )?;
    assert_eq!(out.unwrap(), BTreeSet::from([note(N2, false)]));
    // 3. two different honest notes in one cell: dropped, not misread
    queue(lab.clients[1].0.path(), NOTE, false)?;
    queue(lab.clients[2].0.path(), N2, false)?;
    let out = run(&mut lab, 33, |i| (i == 1 || i == 2).then_some(7), |_, _| {})?;
    assert!(out.unwrap().is_empty());
    // 4. noise in one cell: ignored in silence, the honest note is still read
    queue(lab.clients[3].0.path(), NOTE, false)?;
    let out = run(
        &mut lab,
        34,
        |i| (i == 3).then_some(8),
        |i, b| {
            if i == 5 {
                put(b, 100, &[0xAB; 32]);
            }
        },
    )?;
    assert_eq!(out.unwrap(), BTreeSet::from([note(NOTE, false)]));
    // 5. noise everywhere: the round is lost and the honest note is burnt for good
    queue(lab.clients[4].0.path(), NOTE, false)?;
    let out = run(
        &mut lab,
        35,
        |i| (i == 4).then_some(8),
        |i, b| {
            if i == 5 {
                b.iter_mut().for_each(|x| *x ^= 0x5A)
            }
        },
    )?;
    assert!(out.is_none());
    queue(lab.clients[4].0.path(), NOTE, false)?;
    let out = run(&mut lab, 36, |i| (i == 4).then_some(8), |_, _| {})?;
    assert!(out.unwrap().is_empty(), "burnt note left again");
    // 6. probing every cell with a guessed note: the round is refused, nothing is learnt from the output
    queue(lab.clients[6].0.path(), NOTE, false)?;
    let out = run(
        &mut lab,
        37,
        |i| (i == 6).then_some(8),
        |i, b| {
            if i == 5 {
                for slot in 0..CELLS {
                    put(b, slot, &cell(NOTE, false));
                }
            }
        },
    )?;
    assert!(out.is_none());
    // 7. more valid notes than members from one sender: refused
    let out = run(
        &mut lab,
        38,
        |_| None,
        |i, b| {
            if i == 5 {
                let mut slot = 0;
                for path in ["/search", "/s", "/results", "/find"] {
                    for term in ["q", "query", "search", "term", "keyword"] {
                        let line = format!("www.example.org www.example.org {path} {term}");
                        if let Some(c) = policy.cell(&line, false) {
                            put(b, slot, &c);
                            slot += 1;
                        }
                    }
                }
                assert!(slot >= 17);
            }
        },
    )?;
    assert!(out.is_none());
    Ok(())
}

#[test]
fn a7_one_lifetime_attempt_per_site_across_forms_prefixes_and_reactivation() -> Result<()> {
    let mut lab = lab_n(8, Policy::synthetic(OTHER)?);
    let dir = lab.clients[0].0.path().to_owned();
    queue(&dir, NOTE, false)?;
    queue(&dir, N2, false)?;
    let sent = run(&mut lab, 31, |_| Some(77), |_, _| {})?.unwrap();
    assert_eq!(sent.len(), 1);
    let text = fs::read_to_string(dir.join("group-test.json"))?;
    for line in [NOTE, N2] {
        assert!(!text.contains(&hex::encode(lab.policy.cell(line, false).unwrap())));
        assert!(!text.contains(line));
    }
    assert!(text.contains(&hex::encode(Sha256::digest("example.org"))));
    enable(&dir, false)?;
    enable(&dir, true)?;
    lab.policy.sites.insert(0, "shop.example.org".into());
    lab.policy.sites.insert(0, "www.example.net".into());
    lab.policy.sites.sort();
    for line in [NOTE, N2, "shop.example.org shop.example.org /search date:yyyy-mm-dd q"] {
        queue(&dir, line, false)?;
    }
    assert!(run(&mut lab, 132, |_| Some(77), |_, _| {})?.unwrap().is_empty());
    assert!(!dir.join("mix-proof-31").exists());
    let other = "www.example.net www.example.net /search q";
    queue(&dir, other, false)?;
    assert_eq!(run(&mut lab, 133, |_| Some(1), |_, _| {})?.unwrap(), BTreeSet::from([(other.into(), false)]));
    Ok(())
}

#[test]
fn a8_sender_of_a_note_can_never_ask_for_its_retest() -> Result<()> {
    let mut lab = lab_n(8, Policy::synthetic("")?);
    let dir = lab.clients[0].0.path().to_owned();
    queue(&dir, NOTE, false)?;
    assert_eq!(run(&mut lab, 31, |i| (i == 0).then_some(1), |_, _| {})?.unwrap().len(), 1);
    lab.policy = Policy::synthetic(NOTE)?;
    queue(&dir, NOTE, true)?;
    assert!(run(&mut lab, 32, |i| (i == 0).then_some(1), |_, _| {})?.unwrap().is_empty());
    Ok(())
}

#[test]
fn a9_coin_and_slot_draw_match_a_seeded_reference() {
    use rand::{rngs::StdRng, SeedableRng};
    let mut actual = StdRng::seed_from_u64(319);
    let mut expected = actual.clone();
    let mut positions = BTreeSet::new();
    let mut sent = 0;
    for _ in 0..8192 {
        let got = draw(&mut actual);
        let reference = expected.gen_bool(0.5).then(|| expected.gen_range(0..1024usize));
        assert_eq!(got, reference);
        if let Some(slot) = got {
            sent += 1;
            positions.insert(slot);
        }
    }
    assert!((3750..4450).contains(&sent));
    assert!(positions.len() > 950);
}

#[test]
#[ignore = "manual timing comparison with 40,000 synthetic sites"]
fn a10_timing_note_versus_no_note() -> Result<()> {
    let sites: Vec<String> = (0..40_000).map(|i| format!("www.s{i:05}.org")).collect();
    let mut lab =
        lab_n(8, Policy { version: 1, sites: sites.clone(), published: BTreeSet::new(), words: Default::default() });
    let dir = lab.clients[0].0.path().to_owned();
    for pending in [1usize, 128] {
        transaction(&dir, |j| {
            j.pending.clear();
            for s in sites.iter().skip(10 * pending).take(pending) {
                j.pending.insert((format!("{s} {s} /search q"), false));
            }
            Ok(())
        })?;
        let (mut with, mut without) = (vec![], vec![]);
        for t in 0..60 {
            let day = 31 + (pending as Day) * 100 + t as Day;
            let (round, mut parts) = lab.start(day)?;
            let roster = round.roster().clone();
            let p = parts.remove(0);
            let slot = (t % 2 == 0).then_some(9);
            if slot.is_some() {
                transaction(&dir, |j| {
                    let s = &sites[20_000 + day as usize];
                    j.pending.insert((format!("{s} {s} /search q"), false));
                    Ok(())
                })?;
            }
            let start = std::time::Instant::now();
            let s = lab.block(p, 0, &roster, slot)?;
            let took = start.elapsed();
            assert_eq!(s.block.len(), SIZE);
            if slot.is_some() {
                with.push(took)
            } else {
                without.push(took)
            }
        }
        with.sort();
        without.sort();
        println!(
            "timing of one block, 40000 sites, about {pending} waiting: coin yes median {:?} (fastest {:?}); coin no median {:?} (fastest {:?})",
            with[15], with[0], without[15], without[0]
        );
    }
    Ok(())
}

#[test]
fn a11_three_notes_in_one_cell_are_not_read_as_a_fourth() -> Result<()> {
    // /search (0) ^ /s (1) ^ /results (2) = /search/results (3): without the 7-byte check the sum is a valid note nobody sent.
    let mut lab = lab_n(16, Policy::synthetic(OTHER)?);
    let third = "www.example.org www.example.org /results q";
    for (i, line) in [NOTE, N2, third].into_iter().enumerate() {
        queue(lab.clients[i].0.path(), line, false)?;
    }
    let out = run(&mut lab, 31, |i| (i < 3).then_some(7), |_, _| {})?;
    assert!(out.unwrap().is_empty());
    Ok(())
}

#[test]
fn a12_each_random_draw_reaches_the_correct_cell() -> Result<()> {
    // Exercise both ends of the table without probabilistic pass conditions.
    let mut lab = lab_n(8, Policy::synthetic("")?);
    let (round, parts) = lab.start(31)?;
    let mut total = vec![0; SIZE];
    let mut expected = vec![0; SIZE];
    for (i, p) in parts.into_iter().enumerate() {
        let slot = [0, 1, 63, 255, 512, 767, 999, 1023][i];
        queue(lab.clients[i].0.path(), NOTE, false)?;
        xor(&mut total, &lab.block(p, i, round.roster(), Some(slot))?.block);
        put(&mut expected, slot, &lab.policy.cell(NOTE, false).unwrap());
    }
    assert_eq!(total, expected);
    Ok(())
}

#[test]
fn a13_roster_with_members_out_of_order_is_refused() -> Result<()> {
    let lab = lab_n(8, Policy::synthetic(OTHER)?);
    let mut parts = lab.members(31);
    let own = parts.remove(0);
    let members: Vec<Member> =
        std::iter::once(own.member.clone()).chain(parts.iter().map(|p| p.member.clone())).collect();
    let mut roster = forged(31, &lab.policy, members, &lab.issuer);
    roster.members.reverse();
    roster.signature = lab.issuer.sign(&roster.id());
    let (dir, key) = &lab.clients[0];
    assert!(own.prepare(dir.path(), 31, &lab.policy, key, &lab.issuer.verifying_key(), &roster, None).is_err());
    Ok(())
}

#[test]
fn no_submission_escapes_an_unconfirmed_journal() -> Result<()> {
    for fail in [&profile_files::FAIL_FILE_SYNC, &profile_files::FAIL_FOLDER_SYNC] {
        let mut lab = Lab::new()?;
        let dir = lab.clients[0].0.path().to_owned();
        queue(&dir, NOTE, false)?;
        let (round, mut parts) = lab.start(31)?;
        fail.with(|flag| flag.set(true));
        let result = lab.block(parts.remove(0), 0, round.roster(), Some(7));
        assert!(result.is_err());
        assert!(!dir.join("mix-proof-31").exists());
        let sealed = transaction(&dir, |j| Ok(j.sealed))?;
        // A failed file sync leaves the old state. A failed directory sync leaves
        // the renamed state in place, but the caller never received a block.
        assert_eq!(sealed, if std::ptr::eq(fail, &profile_files::FAIL_FILE_SYNC) { None } else { Some(31) });
    }
    Ok(())
}

#[test]
fn every_place_recomputes_its_group_even_when_the_issuer_signs_a_substitution() -> Result<()> {
    let mut lab = lab_n(64, Policy::synthetic("")?);
    let mut parts = lab.members(31);
    let all = parts.iter().map(|p| p.member.clone()).collect();
    let rounds = lab.server.open_all(31, &lab.policy, all, &lab.issuer)?;
    assert_eq!(rounds.len(), 2);
    let own = parts.remove(0);
    let (valid, other) = if rounds[0].roster().members.iter().any(|m| m.identity == own.member.identity) {
        (rounds[0].roster(), rounds[1].roster())
    } else {
        (rounds[1].roster(), rounds[0].roster())
    };
    let mut manual = valid.clone();
    let peer = manual.members.iter_mut().find(|m| m.identity != own.member.identity).unwrap();
    *peer = other.members[0].clone();
    manual.members.sort_by_key(|m| m.identity);
    manual.signature = lab.issuer.sign(&manual.id());
    assert_eq!(lab.block(own, 0, &manual, Some(0)).unwrap_err().to_string(), "not the assigned group");
    let mut bad = valid.clone();
    std::sync::Arc::make_mut(&mut bad.directory).signature = lab.issuer.sign(b"invalid");
    let known = valid.directory.identities.iter().map(|k| (*k, 1)).collect();
    assert!(bad.verify(31, &lab.policy, &known, &lab.issuer.verifying_key()).is_err());
    valid.verify(31, &lab.policy, &known, &lab.issuer.verifying_key())?;
    let mut young = known.clone();
    young.insert(valid.members[0].identity, 2);
    assert!(valid.verify(31, &lab.policy, &young, &lab.issuer.verifying_key()).is_err());
    // Even a perfectly signed alternative directory cannot omit a known eligible identity.
    let mut second = lab.members(31);
    let own = second.remove(0);
    let few = std::iter::once(own.member.clone()).chain(second.iter().take(7).map(|p| p.member.clone())).collect();
    let subset = forged(31, &lab.policy, few, &lab.issuer);
    assert_eq!(lab.block(own, 0, &subset, None).unwrap_err().to_string(), "directory differs from local enrollment");
    Ok(())
}

#[test]
fn exactly_thirty_three_valid_old_members_cannot_form_one_group() -> Result<()> {
    let lab = lab_n(33, Policy::synthetic("")?);
    let mut parts = lab.members(31);
    let roster = forged(31, &lab.policy, parts.iter().map(|p| p.member.clone()).collect(), &lab.issuer);
    assert_eq!(lab.block(parts.remove(0), 0, &roster, None).unwrap_err().to_string(), "wrong group size");
    Ok(())
}

#[test]
fn public_group_vectors_use_only_the_sorted_directory_version_and_utc_day() {
    // Independent SHA-256 reference vectors for 33 synthetic, repeated-byte identifiers.
    let issuer = SigningKey::generate(&mut OsRng);
    for (day, first) in [
        (31, [0, 5, 7, 8, 9, 10, 11, 12, 15, 17, 19, 20, 21, 22, 23, 25, 26]),
        (32, [0, 3, 6, 7, 8, 9, 10, 13, 18, 19, 20, 22, 23, 27, 28, 29, 31]),
    ] {
        let keys = (0..33).rev().map(|n| [n; 32]).collect();
        let directory = Directory::signed(day, 1, keys, &issuer);
        let groups = directory.groups();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].iter().map(|key| key[0]).collect::<Vec<_>>(), first);
        assert_eq!(groups[1].len(), 16);
        assert!(groups[0].is_disjoint(&groups[1]));
        assert!(directory.verify(day + 1, &issuer.verifying_key()).is_err());
    }
}
