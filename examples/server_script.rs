//! Prints a script that Crawlspace runs on an Ubuntu server, to try it on a test machine:
//!   cargo run --example server_script -- check | ssh test-machine sudo -n bash -s
//! With an answer of "check" in a file: add, remove, replace, apply.
use crawlspace::core::apps::{list_script, power_script, Kind, Power};
use crawlspace::core::create::Setup;
use crawlspace::core::ubuntu::*;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    let setup = Setup { time_zone: "Europe/Amsterdam".into(), packages: "curl tree".into(), security_updates: true };
    let report = |file: &str| read_report(&std::fs::read_to_string(file).unwrap()).expect("not a whole answer");
    let script = match a[..] {
        ["check"] => check_script(&setup.packages),
        ["apps"] => list_script(),
        [what @ ("start" | "stop" | "restart"), kind, id] => {
            let power = [Power::Start, Power::Stop, Power::Restart].into_iter().find(|p| p.word().eq_ignore_ascii_case(what)).unwrap();
            power_script(if kind == "container" { Kind::Container } else { Kind::Service }, id, power)
        }
        ["update"] => update_script(false, false),
        ["upgrade"] => upgrade_script(),
        ["state"] => UPGRADE_STATE.into(),
        ["back"] => back_script(),
        ["on", id] => source_script(id),
        ["progress", kind] => crawlspace::core::work::progress_script(kind == "upgrade"),
        ["show", file] => format!("{:#?}\n{:?}\n", report(file), report(file).differences(&setup)),
        ["apply", file, n] => report(file).differences(&setup)[n.parse::<usize>().unwrap()].script(&setup),
        ["mount", target] => mount_script(target),
        ["add", file, server, path, name] => {
            let (old, s) = (report(file).fstab, Share { server: server.into(), path: path.into(), name: name.into(), read_only: false });
            fstab_script(&old, &add(&old, &s).unwrap(), Change::Add, &s.target())
        }
        ["remove", file, target] => fstab_script(&report(file).fstab, &remove(&report(file).fstab, target).unwrap(), Change::Remove, target),
        ["replace", file, target, server, path] => {
            let s = Share { server: server.into(), path: path.into(), name: "x".into(), read_only: false };
            fstab_script(&report(file).fstab, &replace(&report(file).fstab, target, &s).unwrap(), Change::Replace, target)
        }
        ["compare", target, server, path] => compare_script(target, &Share { server: server.into(), path: path.into(), name: "x".into(), read_only: false }),
        _ => panic!("see the top of this file"),
    };
    print!("{script}");
}
