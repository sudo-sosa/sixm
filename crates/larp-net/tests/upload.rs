//! What a crowd in one spot costs the server to send: 40 bots within a few
//! metres of each other, each sending its state 20 times a second and, if
//! asked, a body pose of a player's usual size with each. Every bot joins
//! through its own relay, which counts the UDP bytes and packets the server
//! sends it, so the numbers are the server's real upload (UDP payload; add
//! 28 bytes a packet for IPv4 and UDP headers).
//!
//! Run by hand, it is slow:
//! `cargo test -p larp-net --test upload -- --ignored --nocapture`
#[allow(dead_code)]
mod support {
    pub mod relay;
}
use larp_net::{Client, Identity, PlayerState, server};
use std::{
    thread,
    time::{Duration, Instant},
};
use support::relay::{Profile, Relay};

const CROWD: usize = 40;
/// A near, clean line with room to spare: only the server's own choices count.
const CLEAN: Profile = Profile { leg_ms: 1, jitter_ms: 0, loss_per_mille: 0, reorder_per_mille: 0, bytes_per_s: 200_000_000 };
/// About what `pose.rs` sends for a player: a 4-byte rig print and the rest
/// (model, mask of ~560 bones, ~80 turned bones at 6 bytes, a few placed).
const POSE_BYTES: usize = 620;
const WARM: Duration = Duration::from_secs(3);
const MEASURE: Duration = Duration::from_secs(10);

struct Sample {
    mbit_s: f64,
    packets_s: f64,
    bytes_per_packet: f64,
}

fn measure(poses: bool) -> Sample {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap();
    let host = rt
        .block_on(server::start(server::ServerOptions { bind: ([127, 0, 0, 1], 0).into(), max_players: 64, ..Default::default() }, |_| {}))
        .unwrap();
    let bots: Vec<(Client, Relay)> = (0..CROWD)
        .map(|i| {
            let relay = Relay::new(host.addr, i as u64 + 101, CLEAN);
            let c = Client::connect(&relay.addr.to_string(), &format!("bot-{i}"), Identity::generate().unwrap()).unwrap();
            (c, relay)
        })
        .collect();
    let until = Instant::now() + Duration::from_secs(30);
    let start = Instant::now();
    let mut counted: Option<(Instant, Vec<(u64, u64)>)> = None;
    for seq in 1u32.. {
        let t = start.elapsed().as_secs_f32();
        for (i, (c, _)) in bots.iter().enumerate() {
            // Each walks a 3 m circle around its own spot; all within ~15 m.
            let a = t * 0.8 + i as f32;
            let at = [(i % 8) as f32 * 2.0 + 3.0 * a.cos(), (i / 8) as f32 * 2.0 + 3.0 * a.sin(), 30.0];
            c.send_state(PlayerState {
                seq,
                time: (t * 1000.0) as u32,
                pos: at,
                heading: (a.to_degrees() + 90.0) % 360.0,
                speed: 2.4,
                velocity: [-2.4 * a.sin(), 2.4 * a.cos(), 0.0],
                health: 200,
                model: 0x705e_61f2,
                ..PlayerState::default()
            });
            if poses {
                let mut pose = vec![0u8; POSE_BYTES];
                for (k, b) in pose.iter_mut().enumerate() {
                    *b = (k as u32 ^ seq ^ i as u32).wrapping_mul(2_654_435_761) as u8;
                }
                c.send_pose(seq, pose);
            }
        }
        let now = Instant::now();
        if counted.is_none() {
            let all_in = bots.iter().all(|(c, _)| c.view().players.len() == CROWD - 1);
            assert!(all_in || now < until, "not all bots see each other");
            if all_in && now.duration_since(start) >= WARM {
                counted = Some((now, bots.iter().map(|(_, r)| r.bytes()).zip(bots.iter().map(|(_, r)| r.packets())).map(|(b, p)| (b.1, p.1)).collect()));
            }
        } else if let Some((from, ref before)) = counted
            && now.duration_since(from) >= MEASURE
        {
            let secs = now.duration_since(from).as_secs_f64();
            let (mut bytes, mut packets) = (0u64, 0u64);
            for ((_, r), (b0, p0)) in bots.iter().zip(before) {
                bytes += r.bytes().1 - b0;
                packets += r.packets().1 - p0;
            }
            drop(bots);
            drop(host);
            return Sample {
                mbit_s: bytes as f64 * 8.0 / secs / 1e6,
                packets_s: packets as f64 / secs,
                bytes_per_packet: bytes as f64 / packets.max(1) as f64,
            };
        }
        thread::sleep(Duration::from_millis(50).saturating_sub(now.elapsed()));
    }
    unreachable!()
}

#[test]
#[ignore = "slow: about 40 s; run by hand with --ignored --nocapture"]
fn a_crowd_in_one_spot_costs_the_server_this_much_upload() {
    let states = measure(false);
    let both = measure(true);
    let line = |name: &str, s: &Sample| {
        println!(
            "{name:<16} {:>7.1} Mbit/s UDP payload, {:>7.1} Mbit/s with IP+UDP, {:>8.0} packets/s, {:>6.0} bytes a packet",
            s.mbit_s,
            s.mbit_s + s.packets_s * 28.0 * 8.0 / 1e6,
            s.packets_s,
            s.bytes_per_packet
        );
    };
    println!("{CROWD} players within ~15 m, states at 20 Hz, poses of {POSE_BYTES} bytes");
    line("states only", &states);
    line("states + poses", &both);
    println!("poses alone      {:>7.1} Mbit/s", both.mbit_s - states.mbit_s);
    assert!(both.mbit_s > states.mbit_s);
}
