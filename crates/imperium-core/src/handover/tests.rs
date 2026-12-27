use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct World {
    home: HomeSide,
    far: FarSide,
    /// Everything ever sent: each may arrive now, late, twice or never (which also stands for a
    /// crash between the write and the send).
    requests: BTreeSet<(u8, u64)>,
    answers: BTreeSet<(u8, u64)>,
}

const REQUESTS: [fn(Epoch) -> Request; 5] = [
    Request::Stage,
    Request::Activate,
    Request::Freeze,
    Request::Cancel,
    Request::Close,
];
const FARS: [Far; 7] = [
    Far::Nothing,
    Far::Staged,
    Far::Active,
    Far::Frozen,
    Far::Tombstone(Ended::NeverActivated),
    Far::Tombstone(Ended::Returned),
    Far::Tombstone(Ended::Kept),
];
/// Enough for a hand-over, a released way back, a return and a second hand-over.
const LAST_EPOCH: u64 = 4;

fn send(world: &mut World, request: Option<Request>) {
    let Some(request) = request else { return };
    for (kind, make) in REQUESTS.iter().enumerate() {
        let (Request::Stage(e)
        | Request::Activate(e)
        | Request::Freeze(e)
        | Request::Cancel(e)
        | Request::Close(e)) = request;
        if make(e) == request {
            world.requests.insert((kind as u8, e.0));
        }
    }
}

fn steps(world: &World) -> Vec<World> {
    let mut next = Vec::new();
    let user: [fn(&mut HomeSide) -> Option<Request>; 5] = [
        HomeSide::begin,
        HomeSide::cancel,
        |home| home.want_back(),
        HomeSide::finish_return,
        HomeSide::release,
    ];
    for act in user {
        let mut after = world.clone();
        let request = act(&mut after.home);
        send(&mut after, request);
        next.push(after);
    }
    for &(kind, epoch) in &world.requests {
        let mut after = world.clone();
        let status = after.far.receive(REQUESTS[kind as usize](Epoch(epoch)));
        let far = FARS.iter().position(|far| *far == status.far).unwrap();
        after.answers.insert((far as u8, status.epoch.0));
        next.push(after);
    }
    for &(far, epoch) in &world.answers {
        let mut after = world.clone();
        let request = after.home.answered(Status {
            far: FARS[far as usize],
            epoch: Epoch(epoch),
        });
        send(&mut after, request);
        next.push(after);
    }
    let mut expired = world.clone();
    expired.far.expire();
    next.push(expired);
    next.retain(|after| after.home.epoch.0 <= LAST_EPOCH);
    next
}

#[test]
fn no_interleaving_gives_two_owners_or_a_dead_end() {
    let start = World {
        home: HomeSide::default(),
        far: FarSide::default(),
        requests: BTreeSet::new(),
        answers: BTreeSet::new(),
    };
    let mut seen = HashSet::from([start.clone()]);
    let mut queue = VecDeque::from([start]);
    // Sides only, without the messages: from each there must be a way to someone running it.
    let mut edges: HashMap<(HomeSide, FarSide), HashSet<(HomeSide, FarSide)>> = HashMap::new();
    while let Some(world) = queue.pop_front() {
        assert!(!(world.home.may_run() && world.far.may_run()), "{world:?}");
        let from = edges.entry((world.home, world.far)).or_default();
        for after in steps(&world) {
            from.insert((after.home, after.far));
            if seen.insert(after.clone()) {
                queue.push_back(after);
            }
        }
    }
    let mut live: HashSet<(HomeSide, FarSide)> = edges
        .keys()
        .filter(|(home, far)| home.may_run() || far.may_run() || home.epoch.0 == LAST_EPOCH)
        .copied()
        .collect();
    loop {
        let more: Vec<_> = edges
            .iter()
            .filter(|(at, to)| !live.contains(at) && to.iter().any(|to| live.contains(to)))
            .map(|(at, _)| *at)
            .collect();
        if more.is_empty() {
            break;
        }
        live.extend(more);
    }
    for at in edges.keys() {
        assert!(live.contains(at), "no way on from {at:?}");
    }
}

#[test]
fn a_lost_activate_and_an_expired_copy_give_the_session_back() {
    let (mut home, mut far) = (HomeSide::default(), FarSide::default());
    let stage = home.begin().unwrap();
    let activate = home.answered(far.receive(stage)).unwrap();
    assert!(!home.may_run());
    far.expire();
    let status = far.receive(activate);
    assert_eq!(status.far, Far::Tombstone(Ended::NeverActivated));
    home.answered(status);
    assert!(home.may_run() && !far.may_run());
    far.receive(activate);
    assert!(!far.may_run(), "a late activate is refused");
    far.receive(stage);
    assert_eq!(far.state, Far::Tombstone(Ended::NeverActivated));
}

#[test]
fn an_unreadable_record_freezes_and_a_saved_one_reads_back() {
    let folder = std::env::temp_dir().join(format!("imperium-handover-{}", std::process::id()));
    let path = folder.join("s.json");
    let mut record = Record {
        version: VERSION,
        lineage: "l".into(),
        epoch: Epoch(1),
        peer: "box".into(),
        state: State::Home(Home::Away),
        bundle_sha256: String::new(),
        events: 0,
    };
    assert_eq!(load(&path), Loaded::Never);
    save(&path, &record).unwrap();
    assert_eq!(load(&path).refusal().unwrap(), "this session runs on `box`");
    record.version = VERSION + 1;
    save(&path, &record).unwrap();
    assert_eq!(load(&path), Loaded::Unreadable);
    std::fs::write(&path, "{").unwrap();
    assert!(load(&path).refusal().is_some());
    let _ = std::fs::remove_dir_all(folder);
}

#[test]
fn the_marker_keeps_its_size_and_tells_a_restore() {
    let many: Vec<_> = (0..1000)
        .map(|n| (format!("lineage-{n}"), Epoch(n), "computer".to_string()))
        .collect();
    let first = Marker::after(None, &[]);
    let second = Marker::after(Some(&first), &many);
    assert!(serde_json::to_string(&second).unwrap().len() < 2560);
    assert!(!restored(None, None) && !restored(Some(&second), Some(&second)));
    assert!(restored(Some(&first), Some(&second)) && restored(Some(&first), None));
}
