//! Attacks on the sign-in limits of the public listener (PUBLIC_WEB §8, PW-44): spellings, address
//! rotation, a clock that steps back, and floods of invented names and addresses.

use std::net::IpAddr;
use std::net::Ipv6Addr;

use ragon_web_server::public_limits::Config;
use ragon_web_server::public_limits::Decision;
use ragon_web_server::public_limits::Limiter;
use ragon_web_server::public_limits::MAX_TRACKED;
use ragon_web_server::public_limits::addr_key;
use ragon_web_server::public_limits::name_key;

fn limiter() -> Limiter {
    Limiter::new(Config::default()).unwrap()
}

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

/// The first address of the `i`th /64 of a large range.
fn network(i: u32) -> IpAddr {
    IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, (i >> 16) as u16 + 1, i as u16, 0, 0, 0, 1))
}

fn allowed(l: &mut Limiter, addr: IpAddr, name: &str, now: u64) -> bool {
    matches!(l.check_signin(addr, name, now), Decision::Allow)
}

#[test]
fn the_key_of_a_name_is_its_own_key() {
    let cases = [
        format!("{} b", "a".repeat(63)),        // the cut ends on a space
        format!("{}\u{a0}b", "a".repeat(63)), // or on a no-break space
        "\u{130}".repeat(40),                   // one letter that lowercases to two
        "  A  ".to_string(),
        "ann\u{200b}".to_string(),
    ];
    for name in cases {
        let key = name_key(&name);
        assert_eq!(name_key(&key), key, "{name:?}");
    }
}

#[test]
fn every_spelling_of_a_name_spends_one_budget() {
    let mut l = limiter();
    let spellings = ["ann", "ANN", " ann", "ann ", "Ann\u{a0}", "AnN", "\u{2003}ann", "ann\t", "aNN", "ann\n"];
    for (i, name) in spellings.iter().enumerate() {
        let from = ip(&format!("192.0.2.{}", i + 1));
        assert!(allowed(&mut l, from, name, 1000 + i as u64), "{name:?} refused early");
        l.record_failure(from, name, 1000 + i as u64);
    }
    assert!(!allowed(&mut l, ip("192.0.2.200"), "ann", 1100));
}

#[test]
fn addresses_of_one_network_spend_one_budget() {
    let mut l = limiter();
    for i in 0..20u16 {
        let (from, name) = (ip(&format!("2001:db8:1:2:{:x}::{:x}", i + 1, i + 7)), format!("n{i}"));
        assert!(allowed(&mut l, from, &name, 2000 + u64::from(i)), "refused early at {i}");
        l.record_failure(from, &name, 2000 + u64::from(i));
    }
    assert!(!allowed(&mut l, ip("2001:db8:1:2:ffff::1"), "n99", 2100));
    assert_eq!(addr_key(ip("::ffff:192.0.2.5")), ip("192.0.2.5"));
}

#[test]
fn a_day_of_guesses_from_ever_new_networks_stays_within_the_account_budget() {
    let mut l = limiter();
    let mut guesses = 0;
    for second in 0..86_400u32 {
        let now = 10_000 + u64::from(second);
        if allowed(&mut l, network(second), "ann", now) {
            guesses += 1;
            l.record_failure(network(second), "ann", now);
        }
    }
    // Ten a lockout, and the growing lockouts leave room for at most eight in a day.
    assert!(guesses <= 80, "{guesses} guesses");
}

#[test]
fn a_clock_that_steps_back_shortens_no_lockout() {
    let mut l = limiter();
    for i in 0..10 {
        let from = ip(&format!("192.0.2.{}", 10 + i));
        assert!(allowed(&mut l, from, "ann", 5000));
        l.record_failure(from, "ann", 5000);
    }
    for now in [5001, 10, 0] {
        assert!(!allowed(&mut l, ip("192.0.2.1"), "ann", now), "{now}");
    }
}

#[test]
fn a_success_on_ones_own_account_forgives_nothing_on_anothers() {
    let mut l = limiter();
    let attacker = ip("192.0.2.1");
    for i in 0..4 {
        l.check_signin(attacker, "victim", 100 + i);
        l.record_failure(attacker, "victim", 100 + i);
    }
    l.check_signin(attacker, "mine", 200);
    l.record_success(attacker, "mine", 200);
    for i in 0..6 {
        let from = ip(&format!("198.51.100.{}", i + 1));
        l.check_signin(from, "victim", 300 + i);
        l.record_failure(from, "victim", 300 + i);
    }
    assert!(!allowed(&mut l, ip("203.0.113.1"), "victim", 400));
}

#[test]
fn a_flood_of_names_and_addresses_releases_no_lock_and_no_refused_address() {
    let mut l = limiter();
    for i in 0..10 {
        let from = ip(&format!("192.0.2.{}", 10 + i));
        l.check_signin(from, "victim", 5000);
        l.record_failure(from, "victim", 5000);
    }
    let refused = ip("203.0.113.9");
    for i in 0..20 {
        l.check_signin(refused, &format!("x{i}"), 5000);
        l.record_failure(refused, &format!("x{i}"), 5000);
    }
    for i in 0..MAX_TRACKED as u32 + 200 {
        let name = format!("flood{i}");
        if allowed(&mut l, network(i), &name, 5001) {
            l.record_failure(network(i), &name, 5001);
        }
    }
    assert!(!allowed(&mut l, ip("2001:db8:ffff:ffff::1"), "victim", 5002));
    assert!(!allowed(&mut l, refused, "y", 5002));
}

#[test]
fn a_flood_of_addresses_does_not_close_the_sign_in_to_everyone_else() {
    let mut l = limiter();
    for i in 0..MAX_TRACKED as u32 {
        l.check_signin(network(i), "n", 7000);
    }
    assert!(allowed(&mut l, ip("192.0.2.77"), "ann", 7001));
}

#[test]
fn an_address_over_its_rate_is_let_in_again_a_minute_later() {
    let mut l = limiter();
    let from = ip("192.0.2.1");
    let let_in = (0..100).filter(|i| allowed(&mut l, from, "ann", 9000 + i / 10)).count();
    assert_eq!(let_in, Config::default().signin_per_addr_per_min as usize);
    assert!(allowed(&mut l, from, "ann", 9000 + 70));
}
