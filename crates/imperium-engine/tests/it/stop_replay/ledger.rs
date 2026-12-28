//! The event to candidate to attempt mapping. A physical charge counts once per root however many
//! links mention it, and an offer nobody sent stays with zero sends.

use std::collections::BTreeMap;

struct Offer {
    id: &'static str,
    /// The root that pays for this offer's attempts.
    lineage: &'static str,
    event: &'static str,
    candidate: &'static str,
}

struct Attempt {
    id: &'static str,
    cost: u64,
}

/// A link names the offer and the attempt it covers. Links may share evidence.
#[derive(Clone, Copy)]
struct Link {
    offer: &'static str,
    attempt: &'static str,
    evidence: &'static str,
}

#[derive(Debug, PartialEq, Eq)]
enum Reject {
    Unknown,
    Ambiguous,
}

#[derive(Debug, PartialEq, Eq)]
struct Totals {
    /// Cost per root.
    cost: BTreeMap<&'static str, u64>,
    /// Sends per offer, unused offers included.
    sends: BTreeMap<&'static str, u64>,
}

fn total(offers: &[Offer], attempts: &[Attempt], links: &[Link]) -> Result<Totals, Reject> {
    let mut owner: BTreeMap<&str, &str> = BTreeMap::new();
    for link in links {
        if !offers.iter().any(|o| o.id == link.offer)
            || !attempts.iter().any(|a| a.id == link.attempt)
        {
            return Err(Reject::Unknown);
        }
        if owner
            .insert(link.attempt, link.offer)
            .is_some_and(|earlier| earlier != link.offer)
        {
            return Err(Reject::Ambiguous);
        }
    }
    let mut totals = Totals {
        cost: BTreeMap::new(),
        sends: offers.iter().map(|o| (o.id, 0)).collect(),
    };
    for offer in offers {
        for attempt in attempts
            .iter()
            .filter(|a| owner.get(a.id) == Some(&offer.id))
        {
            *totals.cost.entry(offer.lineage).or_default() += attempt.cost;
            *totals.sends.entry(offer.id).or_default() += 1;
        }
    }
    Ok(totals)
}

/// The join the contract forbids: every attempt made at an event is charged to every offer there.
fn event_only_total(offers: &[Offer], attempts: &[(&str, u64)]) -> u64 {
    offers
        .iter()
        .flat_map(|offer| {
            attempts
                .iter()
                .filter(move |(event, _)| *event == offer.event)
                .map(|(_, cost)| cost)
        })
        .sum()
}

fn offer(id: &'static str, event: &'static str, candidate: &'static str) -> Offer {
    Offer {
        id,
        lineage: "root",
        event,
        candidate,
    }
}

fn link(offer: &'static str, attempt: &'static str) -> Link {
    Link {
        offer,
        attempt,
        evidence: "shared",
    }
}

#[test]
fn each_physical_charge_counts_once_and_a_declined_offer_sends_nothing() {
    let offers = [
        offer("o1", "e1", "first"),
        offer("o2", "e1", "second"),
        offer("declined", "e2", "third"),
    ];
    assert!(offers.iter().all(|o| !o.candidate.is_empty()));
    let attempts = [
        Attempt { id: "a1", cost: 4 },
        Attempt { id: "a2", cost: 5 },
        Attempt {
            id: "a2-retry",
            cost: 6,
        },
    ];
    // The repeated link is the same physical attempt seen twice.
    let links = [
        link("o1", "a1"),
        link("o2", "a2"),
        link("o2", "a2-retry"),
        link("o2", "a2-retry"),
    ];
    assert!(links.iter().all(|l| l.evidence == "shared"));
    let totals = total(&offers, &attempts, &links).unwrap();
    assert_eq!(totals.cost, BTreeMap::from([("root", 15)]));
    assert_eq!(
        totals.sends,
        BTreeMap::from([("o1", 1), ("o2", 2), ("declined", 0)])
    );

    let mut ambiguous = links.to_vec();
    ambiguous.push(link("o1", "a2"));
    assert_eq!(
        total(&offers, &attempts, &ambiguous),
        Err(Reject::Ambiguous)
    );
    assert_eq!(
        total(&offers, &attempts, &[link("o1", "missing")]),
        Err(Reject::Unknown)
    );

    let by_event = [("e1", 4), ("e1", 5), ("e1", 6)];
    assert_eq!(event_only_total(&offers, &by_event), 30);
}
