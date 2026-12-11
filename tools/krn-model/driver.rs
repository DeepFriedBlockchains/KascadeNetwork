//! Differential-test driver for the unwired KRN reference model.
//!
//! Compiles `consensus/src/processes/krn.rs` directly (std-only) and replays a line-based block
//! schedule from stdin, printing one canonical state line per block. `krn_diff.py` feeds the
//! same schedule to an independent Python implementation and compares outputs.
//!
//! Build: rustc --edition 2024 -O tools/krn-model/driver.rs -o /tmp/krn-driver
//!
//! Input lines:  `B <daa> <pmt_ms>` starts a block; then events `R <n> <key> <ok>` (register outpoint n
//! with service key k; ok=0 uses a wrong collateral), `H <n> <key>`, `U <n>`; `E` ends a block.
//! Output per block: `<daa> | results | n:state:... ; ... | eligible n,... | waiting n,...`.
#![allow(dead_code)]

#[path = "../../consensus/src/processes/krn.rs"]
mod krn;

use krn::*;
use std::io::{BufRead, Write};

fn op(n: u32) -> Outpoint {
    let mut t = [0u8; 32];
    t[..4].copy_from_slice(&n.to_be_bytes());
    Outpoint { transaction_id: t, index: 0 }
}

fn key(n: u32) -> [u8; 32] {
    let mut k = [0xaau8; 32];
    k[..4].copy_from_slice(&n.to_be_bytes());
    k
}

fn err_name(e: &KrnError) -> String {
    let s = format!("{e:?}");
    s.split([' ', '(', '{']).next().unwrap().to_string()
}

fn main() {
    let mut reg = KrnRegistry::new(KrnParams::five_bps());
    let mut names: std::collections::BTreeMap<KrnId, u32> = Default::default();
    let stdin = std::io::stdin();
    let mut out = std::io::BufWriter::new(std::io::stdout());
    let mut clock = Clock::nominal(0);
    let mut events: Vec<KrnEvent> = Vec::new();
    for line in stdin.lock().lines() {
        let line = line.unwrap();
        let f: Vec<&str> = line.split_whitespace().collect();
        match f.as_slice() {
            ["B", d, m] => {
                clock = Clock { daa: d.parse().unwrap(), pmt_ms: m.parse().unwrap() };
                events.clear();
            }
            ["R", n, k, ok] => {
                let n: u32 = n.parse().unwrap();
                names.insert(krn_id(&op(n)), n);
                let collateral = if *ok == "1" { KRN_COLLATERAL_KAZMI } else { KRN_COLLATERAL_KAZMI + 1 };
                events.push(KrnEvent::Register {
                    outpoint: op(n),
                    collateral,
                    service_key: key(k.parse().unwrap()),
                    reward_script: vec![n as u8],
                });
            }
            ["H", n, k] => {
                let n: u32 = n.parse().unwrap();
                names.insert(krn_id(&op(n)), n);
                events.push(KrnEvent::Heartbeat { id: krn_id(&op(n)), service_key: key(k.parse().unwrap()) });
            }
            ["U", n] => {
                let n: u32 = n.parse().unwrap();
                names.insert(krn_id(&op(n)), n);
                events.push(KrnEvent::Unbond { id: krn_id(&op(n)) });
            }
            ["E"] => {
                let res = reg.apply_block_at(clock, &events).unwrap();
                reg.check_invariants().unwrap();
                let res: Vec<String> = res.iter().map(|r| r.as_ref().map_or_else(err_name, |_| "ok".into())).collect();
                let mut recs: Vec<String> = Vec::new();
                for r in reg.records() {
                    let st = match r.state {
                        KrnState::Activating { until, streak_start } => {
                            format!("act:{until}:{}", streak_start.map_or("-".to_string(), |s| s.to_string()))
                        }
                        KrnState::Qualifying { streak_start: Some(s) } => format!("qs:{s}"),
                        KrnState::Qualifying { streak_start: None } => "qn".into(),
                        KrnState::Qualified { since } => format!("ok:{since}"),
                        KrnState::Abandoned => "ab".into(),
                        KrnState::Unbonding { release_at } => format!("ub:{release_at}"),
                        KrnState::Released => "rel".into(),
                    };
                    recs.push(format!("{}:{}:{}:{:?}", names[&r.id], st, r.queue_seq, r.last_heartbeat));
                }
                let el: Vec<String> = reg.eligible_set().iter().map(|e| names[&e.0].to_string()).collect();
                let wq: Vec<String> = reg.waiting_queue().iter().map(|i| names[i].to_string()).collect();
                writeln!(out, "{} | {} | {} | {} | {}", clock.daa, res.join(","), recs.join(";"), el.join(","), wq.join(",")).unwrap();
            }
            _ => panic!("bad input line: {line}"),
        }
    }
}
