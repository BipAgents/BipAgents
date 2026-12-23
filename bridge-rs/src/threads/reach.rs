//! Which rows of a conversation a read takes. Never all of them to show a part (Alex, 21/12: « il n'y a qu'une seule
//! conversation […] ne jamais essayer de load toute la conversation »): with years in it, each refresh of the screen read
//! them all, seconds long, and the bridge kept gigabytes of it.
//!
//! A read takes the rows around what it shows, from the start of a turn (or of a long turn's part, timeline.rs `PART`):
//! what the rows before leave to that turn is read from the person's rows alone ([`Going`]). What another row says of
//! these (a compaction's copy, a call's answer) is looked up by its key. A report, an answered card or a payment's line
//! goes after the last row written by then: the earliest time written after the rows read says whether that row is one of
//! them (`until`).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use super::source::{Row, Stored};
use super::timeline::{self, Going, Stretch, Want};
use super::Segment;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reach {
    /// The whole conversation: what needs all of it (a deletion, the person's archive).
    All,
    /// Its end: this many of its last rows at least.
    End(usize),
    /// Around a place (segment, display order): at least this many of the rows before it, this many of those after it.
    Around((u32, i64), usize, usize),
}

/// Rows read first for a page (100 items, their turns and what surrounds them, in most conversations).
pub const FIRST_ROWS: usize = 400;
/// Past this many rows, a read is the whole conversation.
const MOST: usize = 100_000;
pub const TO_THE_END: usize = usize::MAX / 8;

impl Reach {
    /// Four times more on the sides where what was read is not enough.
    pub fn more(self, before: bool, after: bool) -> Reach {
        let four = |rows: usize, more: bool| if more && rows < TO_THE_END { rows.max(50) * 4 } else { rows };
        match self {
            Reach::End(n) if n < MOST => Reach::End(n * 4),
            Reach::Around(at, back, on) if (!before || back < MOST) && (!after || on < MOST) => Reach::Around(at, four(back, before), four(on, after)),
            _ => Reach::All,
        }
    }

    /// Where to read for the page `want` asks for: from its cursor, wherever the conversation ends.
    pub fn of(want: &Want) -> Reach {
        let at = |cursor: &str| timeline::cursor_pos(cursor).map(|(segment, order, _)| (segment, order));
        // several rows to an item, in the turns with tools
        let rows = |items: usize| (items * 4).clamp(100, 2 * FIRST_ROWS);
        let size = |chosen: usize| if want.chosen { chosen } else { want.limit };
        if let Some(at) = want.after.as_deref().and_then(at) {
            return Reach::Around(at, 100, rows(size(timeline::CATCH_UP_PAGE)));
        }
        match want.before.as_deref().and_then(at) {
            Some(at) => Reach::Around(at, rows(size(timeline::OLDER_PAGE)), 100),
            None => Reach::End(rows(size(timeline::LATEST_PAGE))),
        }
    }
}

/// A segment's rows as read.
#[derive(Debug, Default)]
pub struct Part {
    /// The rows of `places`; and from anywhere else in the segment, each other copy of these messages (a compaction's) and
    /// the answer of each of their calls.
    pub rows: Arc<Vec<Row>>,
    pub places: Range<i64>,
    /// The segment's first place.
    pub first: i64,
    /// The messages at its start that repeat the segment before's last ones.
    pub skip: HashSet<String>,
}

/// The rows of a conversation as read.
#[derive(Debug)]
pub struct Found {
    /// Each with its segment's index, one after the other.
    pub parts: Vec<(usize, Part)>,
    /// What the rows before leave to them.
    pub going: Going,
    /// The conversation has others before these, after these.
    pub before: bool,
    pub after: bool,
    /// The earliest time written after these; none: any time falls among them.
    pub until: f64,
}

/// How many of a continuation's first rows may repeat its parent's last ones.
const HEAD: usize = 256;

impl Found {
    fn of(segments: &[Segment]) -> Found {
        let root = segments.first().map_or(0, |s| s.position);
        Found { parts: Vec::new(), going: Going::new(root), before: false, after: false, until: f64::INFINITY }
    }

    /// A conversation whose rows were all read, segment by segment.
    pub fn whole(agent: &str, segments: &[Segment], rows: Vec<Arc<Vec<Row>>>) -> Found {
        let mut out = Found::of(segments);
        for (n, own) in rows.iter().enumerate() {
            let skip = match n.checked_sub(1).filter(|_| segments[n].linked == "compression") {
                Some(parent) => timeline::copied_tail(agent, &segments[n].session_id, &own[..own.len().min(HEAD)], &rows[parent]),
                None => HashSet::new(),
            };
            let first = own.first().map_or(0, |r| r.order);
            out.parts.push((n, Part { rows: own.clone(), places: i64::MIN..i64::MAX, first, skip }));
        }
        out
    }
}

/// The messages at the start of a continuation that repeat its parent's last ones, and the first place after them.
type Repeated = (HashSet<String>, i64);

/// A conversation in its store.
struct Line<'a> {
    store: &'a Stored<'a>,
    agent: &'a str,
    segments: &'a [Segment],
    /// `repeated`, segment by segment.
    repeated: RefCell<HashMap<usize, Rc<Repeated>>>,
}

/// The rows `reach` asks for.
pub(super) fn find(store: &Stored, agent: &str, segments: &[Segment], reach: Reach) -> anyhow::Result<Found> {
    let line = Line { store, agent, segments, repeated: Default::default() };
    let mut out = Found::of(segments);
    let Some(end) = segments.len().checked_sub(1) else { return Ok(out) };
    let (from, to) = match reach {
        _ if !store.by_place => return line.whole(),
        Reach::All => return line.whole(),
        Reach::End(count) => (line.back(end, i64::MAX, count.saturating_sub(1))?, None),
        Reach::Around((position, order), before, after) => match segments.iter().position(|s| s.position == position) {
            Some(n) => (line.back(n, order, before)?, line.on(n, order, after)?),
            None => (line.back(end, i64::MAX, FIRST_ROWS)?, None),
        },
    };
    let start = line.turn_start(from.0, from.1)?;
    let (n, low) = match start {
        Some((n, low, going)) if line.has_before(n, low)? => {
            out.going = going;
            out.before = true;
            (n, low)
        }
        _ => (0, i64::MIN),
    };
    let (last, high) = to.unwrap_or((end, i64::MAX));
    for (k, segment) in segments.iter().enumerate().take(last + 1).skip(n) {
        let places = (if k == n { low } else { i64::MIN })..(if k == last { high } else { i64::MAX });
        let session = &segment.session_id;
        let mut rows = store.between(session, &places)?;
        store.add_copies(session, &mut rows, &places)?;
        store.add_answers(session, &mut rows)?;
        rows.sort_by_key(|r| (r.order, r.row));
        out.parts.push((k, Part { rows: Arc::new(rows), places, first: store.first(session)?.unwrap_or(0), skip: line.repeated(k)?.0.clone() }));
    }
    if to.is_some() {
        out.after = true;
        for (k, segment) in segments.iter().enumerate().skip(last) {
            let place = if k == last { high } else { i64::MIN };
            if let Some(at) = store.earliest_from(&segment.session_id, place.max(line.repeated(k)?.1))? {
                out.until = out.until.min(at);
            }
        }
    }
    Ok(out)
}

impl Line<'_> {
    fn whole(&self) -> anyhow::Result<Found> {
        let read = |s: &Segment| self.store.between(&s.session_id, &(i64::MIN..i64::MAX)).map(Arc::new);
        Ok(Found::whole(self.agent, self.segments, self.segments.iter().map(read).collect::<Result<_, _>>()?))
    }

    /// The place `count` rows before `at`, in this segment or those before it; the conversation's start when fewer.
    fn back(&self, mut n: usize, mut at: i64, mut count: usize) -> anyhow::Result<(usize, i64)> {
        loop {
            match self.store.step(&self.segments[n].session_id, at, count, false)? {
                Ok(place) => return Ok((n, place)),
                Err(had) if n > 0 && had <= count => (n, at, count) = (n - 1, i64::MAX, count - had),
                Err(_) => return Ok((n, i64::MIN)),
            }
        }
    }

    /// The place `count` rows after `at` and past it (rows sharing a place are never parted); None: the conversation's end.
    fn on(&self, mut n: usize, mut at: i64, mut count: usize) -> anyhow::Result<Option<(usize, i64)>> {
        loop {
            match self.store.step(&self.segments[n].session_id, at, count, true)? {
                Ok(place) if !self.more(n, place)? => return Ok(None),
                Ok(place) => return Ok(Some((n, place + 1))),
                Err(had) if n + 1 < self.segments.len() => (n, at, count) = (n + 1, i64::MIN, count.saturating_sub(had)),
                Err(_) => return Ok(None),
            }
        }
    }

    fn has_before(&self, n: usize, place: i64) -> anyhow::Result<bool> {
        if self.store.first(&self.segments[n].session_id)?.is_some_and(|first| first < place) {
            return Ok(true);
        }
        for segment in &self.segments[..n] {
            if self.store.first(&segment.session_id)?.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn more(&self, n: usize, place: i64) -> anyhow::Result<bool> {
        if self.store.last(&self.segments[n].session_id)?.is_some_and(|last| last > place) {
            return Ok(true);
        }
        for segment in &self.segments[n + 1..] {
            if self.store.last(&segment.session_id)?.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Where the turn (or a long turn's part) this place is in starts, and what the rows before leave to it. None: at the
    /// conversation's start.
    fn turn_start(&self, mut n: usize, mut at: i64) -> anyhow::Result<Option<(usize, i64, Going)>> {
        let root = self.segments[0].position;
        loop {
            let (session, position) = (&self.segments[n].session_id, self.segments[n].position);
            if let Some(first) = self.store.first(session)? {
                let at = at.max(first);
                let going = self.going(n, at + 1, Going::new(root))?;
                if let Some((part, start)) = going.part_at(position, first, at) {
                    let opened = going.opened.is_some();
                    return Ok(if part > 0 {
                        Some((n, start, self.left_before(n, start)?))
                    } else if opened {
                        Some((n, start, Going::new(root)))
                    } else {
                        None
                    });
                }
            }
            let Some(before) = n.checked_sub(1) else { return Ok(None) };
            n = before;
            at = self.store.last(&self.segments[n].session_id)?.unwrap_or(i64::MIN);
        }
    }

    /// The turn going on before a place of a segment, from the person's rows of that segment: back to the one that opened
    /// it, or to the segment's start.
    fn going(&self, n: usize, place: i64, from: Going) -> anyhow::Result<Going> {
        let mut count = 8;
        loop {
            let (rows, start) = self.store.said_before(&self.segments[n].session_id, place, count)?;
            let mut going = from.clone();
            self.follow(n, &rows, start..place, &mut going)?;
            if start == i64::MIN || going.opened.is_some_and(|(segment, _)| segment == self.segments[n].position) {
                return Ok(going);
            }
            count *= 8;
        }
    }

    fn follow(&self, n: usize, rows: &[Row], places: Range<i64>, going: &mut Going) -> anyhow::Result<()> {
        let segment = &self.segments[n];
        let first = self.store.first(&segment.session_id)?.unwrap_or(0);
        going.next_segment();
        timeline::segment_part(
            self.agent, segment.position, &segment.session_id, rows, &places, first, &self.repeated(n)?.0, going, &mut Stretch::default(),
        );
        Ok(())
    }

    /// What the rows before the later part of a turn leave to it: whose turn it is, and what kind.
    fn left_before(&self, n: usize, place: i64) -> anyhow::Result<Going> {
        let root = self.segments[0].position;
        // back to the segment the turn was opened in, then on again
        let mut from = n;
        while from > 0 {
            let place = if from == n { place } else { i64::MAX };
            if self.going(from, place, Going::new(root))?.opened.is_some() {
                break;
            }
            from -= 1;
        }
        let mut going = Going::new(root);
        for k in from..=n {
            going = self.going(k, if k == n { place } else { i64::MAX }, going)?;
        }
        going.cut_here();
        Ok(going)
    }

    fn repeated(&self, n: usize) -> anyhow::Result<Rc<Repeated>> {
        if n == 0 || self.segments[n].linked != "compression" {
            return Ok(Rc::new((HashSet::new(), i64::MIN)));
        }
        if let Some(known) = self.repeated.borrow().get(&n) {
            return Ok(known.clone());
        }
        let (parent, own) = (&self.segments[n - 1].session_id, &self.segments[n].session_id);
        let low = self.store.step(parent, i64::MAX, timeline::TAIL + 8, false)?.unwrap_or(i64::MIN);
        let high = self.store.step(own, i64::MIN, HEAD, true)?.map_or(i64::MAX, |place| place + 1);
        let mut head = self.store.between(own, &(i64::MIN..high))?;
        head.truncate(HEAD);
        let skip = timeline::copied_tail(self.agent, own, &head, &self.store.between(parent, &(low..i64::MAX))?);
        let again = |r: &&Row| skip.contains(&timeline::message_id(self.agent, own, r));
        let next = head.iter().filter(again).map(|r| r.order + 1).max().unwrap_or(i64::MIN);
        let known = Rc::new((skip, next));
        self.repeated.borrow_mut().insert(n, known.clone());
        Ok(known)
    }
}
