use super::*;
use std::sync::Arc;
use Priority::*;

fn full() -> Pacer {
    Pacer::new(GMAIL_QUOTA_UNITS_PER_MIN)
}

fn secs(s: u64) -> Duration {
    Duration::from_secs(s)
}

/// One call Gmail takes; waits as long as it is told to.
async fn go(p: &Pacer, units: u32, at: Priority) {
    loop {
        match p.acquire_at(units, at).await {
            Ok(t) => return t.worked(),
            Err(Held(ms)) => tokio::time::sleep(Duration::from_millis(ms)).await,
        }
    }
}

/// The most units in any 60 seconds in a row.
fn busiest_minute(calls: &[(Instant, u32)]) -> u32 {
    (0..calls.len())
        .map(|i| calls[i..].iter().take_while(|(t, _)| *t - calls[i].0 < secs(60)).map(|(_, u)| u).sum())
        .max()
        .unwrap_or(0)
}

/// Google's costs since 1 May 2026.
#[test]
fn prv_39_costs_follow_gmail_quota_table() {
    let get = |path, format| units_for("GET", path, format);
    assert_eq!(get("messages/abc", Some("metadata")), 20);
    assert_eq!(get("messages/abc", Some("minimal")), 20);
    assert_eq!(get("messages/abc", Some("raw")), 60);
    assert_eq!(get("messages/abc", Some("full")), 60);
    assert_eq!(get("messages/abc", None), 60, "full is the default");
    assert_eq!(get("drafts/d", Some("raw")), 60);
    assert_eq!(get("drafts/d", Some("metadata")), 20);
    assert_eq!(get("messages/m/attachments/a", None), 20);
    assert_eq!(get("messages", None), 5);
    assert_eq!(get("history", None), 2);
    assert_eq!(get("threads/t", Some("metadata")), 40);
    assert_eq!(get("threads/t", None), 120);
    assert_eq!(units_for("POST", "messages/m/trash", None), 20);
    assert_eq!(units_for("POST", "messages/m/modify", None), 5);
    assert_eq!(units_for("POST", "messages/batchModify", None), 50);
}

/// A long sync stays under the quota in every minute, uses most of it, and never stops
/// for long: the start of the first minute goes out at once, the rest is spread.
#[tokio::test(start_paused = true)]
async fn prv_39_no_minute_goes_over_the_budget_and_none_stands_still() {
    let p = full();
    let t0 = Instant::now();
    let mut calls = vec![];
    while t0.elapsed() < secs(600) {
        go(&p, 20, Sync).await;
        calls.push((Instant::now(), 20));
    }
    assert!(busiest_minute(&calls) <= 5_100, "{}", busiest_minute(&calls));
    let a_minute = calls.len() as u32 * 20 / 10;
    assert!(a_minute >= 4_800, "{a_minute} units a minute");
    let start: u32 = calls.iter().filter(|(t, _)| *t - t0 < Duration::from_millis(100)).map(|(_, u)| u).sum();
    assert!((3_000..3_100).contains(&start), "{start} units at once: a first page of the inbox");
    let pause = calls.windows(2).map(|w| w[1].0 - w[0].0).max().unwrap();
    assert!(pause < secs(5), "stood still for {pause:?}");
}

/// Whatever sync spends, the user's next message goes at once, ten of them a minute; and
/// all together stay under the quota.
#[tokio::test(start_paused = true)]
async fn prv_39_an_opened_message_never_waits_for_sync() {
    let p = Arc::new(full());
    let calls = Arc::new(Mutex::new(vec![]));
    for (units, at) in [(60, Sync), (20, Backfill)] {
        let (p, calls) = (p.clone(), calls.clone());
        tokio::spawn(async move {
            loop {
                go(&p, units, at).await;
                calls.lock().unwrap().push((Instant::now(), units));
            }
        });
    }
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(6_100)).await;
        let asked = Instant::now();
        go(&p, 60, Interactive).await;
        calls.lock().unwrap().push((Instant::now(), 60));
        assert!(asked.elapsed() <= Duration::from_millis(20), "waited {:?}", asked.elapsed());
    }
    let calls = calls.lock().unwrap();
    assert!(busiest_minute(&calls) <= 5_700, "{}", busiest_minute(&calls));
    let backfill = calls.iter().filter(|(_, u)| *u == 20).count();
    assert!(backfill < calls.len() / 2, "new mail goes before a backfill");
}

#[tokio::test(start_paused = true)]
async fn prv_39_a_cancelled_interactive_wait_does_not_stall_backfill() {
    let p = Arc::new(full());
    for _ in 0..95 {
        go(&p, 60, Interactive).await; // the whole minute
    }
    let p2 = p.clone();
    let waiting = tokio::spawn(async move { go(&p2, 60, Interactive).await });
    tokio::time::sleep(Duration::from_millis(10)).await;
    waiting.abort();
    let _ = waiting.await;
    tokio::time::sleep(secs(61)).await;
    let t0 = Instant::now();
    go(&p, 5, Backfill).await;
    assert!(t0.elapsed() < secs(1), "backfill stalled: {:?}", t0.elapsed());
}

/// Each refusal in a row waits longer, up to a minute; a call that works ends the row.
#[tokio::test(start_paused = true)]
async fn prv_28_the_wait_grows_with_each_refusal_in_a_row() {
    let p = full();
    for n in 0..9u32 {
        let t = loop {
            match p.acquire_at(20, Sync).await {
                Ok(t) => break t,
                Err(Held(ms)) => tokio::time::sleep(Duration::from_millis(ms)).await,
            }
        };
        let (wait, most) = (t.refused(None), (1_000u64 << n).min(60_000));
        assert!((most / 2..=most).contains(&wait), "refusal {n}: {wait} ms, not {}..{most}", most / 2);
    }
    go(&p, 20, Sync).await;
    let wait = p.acquire_at(20, Sync).await.ok().unwrap().refused(None);
    assert!(wait <= 1_000, "{wait}");
}

/// Eight calls are out when Gmail starts refusing: that is one refusal, not eight.
#[tokio::test(start_paused = true)]
async fn prv_28_calls_refused_together_count_once() {
    let p = full();
    let mut out = vec![];
    for _ in 0..8 {
        out.push(p.acquire_at(20, Sync).await.ok().unwrap());
    }
    let waits: Vec<u64> = out.into_iter().map(|t| t.refused(None)).collect();
    assert!(waits.iter().all(|w| *w <= 1_000), "{waits:?}");
}

/// After the wait one call goes alone; the others follow when Gmail has taken it.
#[tokio::test(start_paused = true)]
async fn prv_28_one_call_tries_first() {
    let p = Arc::new(full());
    let wait = p.acquire_at(20, Sync).await.ok().unwrap().refused(None);
    assert!(matches!(p.acquire_at(20, Sync).await, Err(Held(_))), "sync is told to come back");
    tokio::time::sleep(Duration::from_millis(wait + 1)).await;
    let trying = p.acquire_at(20, Sync).await.ok().unwrap();
    let p2 = p.clone();
    let next = tokio::spawn(async move { go(&p2, 20, Sync).await });
    tokio::time::sleep(secs(2)).await;
    assert!(!next.is_finished());
    trying.worked();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(next.is_finished());
    // One that got no answer does not leave the others waiting.
    p.acquire_at(20, Sync).await.ok().unwrap().refused(None);
    tokio::time::sleep(secs(2)).await;
    drop(p.acquire_at(20, Sync).await);
    tokio::time::timeout(secs(1), go(&p, 20, Sync)).await.unwrap();
}

/// What the user opens goes first after a refusal, also before Fini's own wait is over.
/// A time that Gmail named is kept by everybody.
#[tokio::test(start_paused = true)]
async fn prv_39_an_opened_message_goes_first_after_a_refusal() {
    let p = full();
    for n in 0..6 {
        let t = loop {
            match p.acquire_at(20, Sync).await {
                Ok(t) => break t,
                Err(Held(ms)) => tokio::time::sleep(Duration::from_millis(ms)).await,
            }
        };
        if n == 5 {
            assert!(t.refused(None) > 10_000, "a long wait by now");
        } else {
            t.refused(None);
        }
    }
    let t0 = Instant::now();
    assert!(matches!(p.acquire_at(20, Sync).await, Err(Held(ms)) if ms > 10_000));
    let opened = p.acquire_at(60, Interactive).await.ok().unwrap();
    assert!(t0.elapsed() <= secs(3), "{:?}", t0.elapsed());
    opened.refused(Some(20_000));
    let t0 = Instant::now();
    p.acquire_at(60, Interactive).await.ok().unwrap().worked();
    assert!(t0.elapsed() >= secs(20), "Gmail said 20 s: {:?}", t0.elapsed());
}

/// Gmail charges twice what the table says: after a few refusals the account settles
/// under what Gmail lets through, and work goes on.
#[tokio::test(start_paused = true)]
async fn prv_28_a_wrong_cost_is_carried() {
    let p = full();
    let t0 = Instant::now();
    let mut taken: VecDeque<(Instant, u32)> = VecDeque::new();
    let (mut worked, mut refused) = (0u32, vec![]);
    while t0.elapsed() < secs(1_800) {
        let t = match p.acquire_at(20, Sync).await {
            Ok(t) => t,
            Err(Held(ms)) => {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                continue;
            }
        };
        let now = Instant::now();
        taken.retain(|(t, _)| now - *t < secs(60));
        if taken.iter().map(|(_, u)| u).sum::<u32>() + 40 > 6_000 {
            t.refused(None);
            refused.push(t0.elapsed().as_secs());
        } else {
            t.worked();
            taken.push_back((now, 40));
            worked += 1;
        }
    }
    // 150 a minute are possible at all.
    assert!(worked / 30 >= 110, "{} messages a minute", worked / 30);
    assert!(refused.len() <= 30, "{} refusals in half an hour: {refused:?}", refused.len());
}

#[tokio::test(start_paused = true)]
async fn an_unlimited_budget_never_waits_but_still_counts() {
    let p = Pacer::new(0);
    let t0 = Instant::now();
    for _ in 0..1000 {
        go(&p, 50, Backfill).await;
    }
    assert_eq!(t0.elapsed(), Duration::ZERO);
    assert_eq!(p.usage(), Usage { calls: 1000, units: 50_000 });
}
