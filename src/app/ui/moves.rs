//! The old shares of all servers on one page: what each server had, and what it gets instead.

use super::care::{Care, OWN};
use super::*;
use crate::{MovedRow, OldRow, Servers, ShareRow};
use crawlspace::core::moves::{self, Choice, Do, Kept, Now, Old};
use crawlspace::core::settings::NasShare;
use crawlspace::core::ubuntu::{Mount, Report};
use crawlspace::net::ubuntu::Job;
use std::collections::VecDeque;

/// Before the datasets in the list of what to do.
const FIRST: [&str; 2] = ["Leave It", "Remove"];

#[derive(Default)]
pub struct Moves {
    old: Vec<Old>,
    to: Vec<NasShare>,
    choices: Vec<usize>,
    /// The user picked something, so the page stays as it is until it is applied.
    touched: bool,
    force: bool,
    waiting: VecDeque<Move>,
    now: Option<Move>,
    results: Vec<(String, String, Option<Result<(), String>>)>,
}

struct Move {
    /// Which of the results it is.
    line: usize,
    server: String,
    job: Job,
}

impl App {
    /// Writes down what a server has now.
    pub fn keep_shares(&mut self, target: &str, r: &Report) {
        if moves::keep(&mut self.settings.kept, target, &r.mounts) {
            self.save();
        }
    }

    fn state_of(&self, k: &Kept) -> Option<Now> {
        let report = self.care.get(&k.server).and_then(Care::report);
        moves::now(k, report.map(|r| &r.mounts[..]), |m| self.is_known(m))
    }

    /// Whether a connected TrueNAS has it. Of one that did not answer yet nothing is said.
    fn is_known(&self, m: &Mount) -> bool {
        self.nas.list.is_empty() || self.nas.list.iter().any(|(a, o)| match &o.reading {
            Some(r) => r.datasets.iter().any(|d| self.mount_of(std::slice::from_ref(m), a, &d.path).is_some()),
            None => true,
        })
    }

    fn old_now(&self) -> Vec<Old> {
        let there: Vec<String> = self.servers().into_iter().map(|s| s.target).collect();
        moves::old(self.settings.kept.iter().filter(|k| there.contains(&k.server)).filter_map(|k| Some((k.clone(), self.state_of(k)?))).collect())
    }

    /// The ones that are not there any more, for the page of a server.
    pub fn had(&self, target: &str) -> Vec<ShareRow> {
        let row = |k: &Kept| ShareRow { source: format!("{}{}", k.source, if k.read_only { ", read only" } else { "" }).into(), target: k.target.as_str().into(), ..Default::default() };
        let mut all: Vec<ShareRow> = self.settings.kept.iter().filter(|k| k.server == target && matches!(self.state_of(k), Some(Now::Off | Now::Unknown))).map(row).collect();
        all.sort_by(|a, b| a.target.cmp(&b.target));
        all
    }

    pub fn forget_share(&mut self, server: &str, at: &str) {
        self.settings.kept.retain(|k| k.server != server || k.target != at);
        self.save();
        self.show_servers();
    }

    /// The card in the list of machines, and the page when it is open.
    pub fn show_old(&self) {
        let Some(w) = &self.main else { return };
        let g = w.global::<Servers>();
        let old = self.old_now();
        // (of a server that did not say yet it is only known what it had)
        let look = |n: Now| old.iter().filter(|o| o.on.iter().any(|s| s.1 == n)).count();
        let (dead, strange, off) = (look(Now::Dead), look(Now::Strange), look(Now::Off));
        let title = match (dead + strange, off) {
            (0, 0) if self.moves.now.is_none() => String::new(),
            _ => "Old Shares".into(),
        };
        let part = |n: usize, what: &str| (n > 0).then(|| format!("{n} {what}"));
        let about = [part(dead, "not mounted or without an answer"), part(strange, "on no connected TrueNAS"), part(off, "taken off")].into_iter().flatten().collect::<Vec<_>>().join(", ");
        g.set_old_title(title.into());
        g.set_old_about(if about.is_empty() { "What was done with them".into() } else { format!("{about}. Replace or remove them on all servers at once").into() });
    }

    pub fn open_old(&mut self) {
        // (after a run the page says what was done until it is opened again)
        if self.moves.now.is_none() {
            self.moves = Moves::default();
        }
        if let Some(w) = &self.main {
            let g = w.global::<Servers>();
            if self.moves.now.is_none() {
                g.set_old_force(false);
            }
            g.set_opened("old".into());
        }
        self.renew_old();
        self.show_moves();
    }

    /// Puts what is known now on the page, unless something is picked there.
    pub fn renew_old(&mut self) {
        let Some(w) = &self.main else { return };
        let g = w.global::<Servers>();
        if g.get_opened() != "old" || self.moves.touched || self.moves.now.is_some() {
            return;
        }
        let (old, to) = (self.old_now(), self.nas_shares());
        if old == self.moves.old && to == self.moves.to && !old.is_empty() {
            return;
        }
        // the one that fits is picked, but only where the old one is gone
        let choices: Vec<usize> = old.iter().map(|o| if o.on.iter().any(|s| s.1 == Now::Dead) { moves::fits(&o.source, &to).map_or(0, |i| i + FIRST.len()) } else { 0 }).collect();
        let names: Vec<(String, String)> = self.servers().into_iter().map(|s| (s.target, s.name)).collect();
        let row = |(i, o): (usize, &Old)| {
            let on = o.on.iter().map(|(k, n)| {
                let name = names.iter().find(|x| x.0 == k.server).map_or(k.server.as_str(), |x| &x.1);
                let more = match n {
                    Now::Off => ", taken off",
                    Now::Unknown => ", does not answer now",
                    Now::Dead | Now::Strange => "",
                };
                format!("{name} at {}{}{more}", k.target.replace(r"\040", " "), if k.read_only { ", read only" } else { "" })
            });
            let fit = moves::fits(&o.source, &to).filter(|_| choices[i] == 0);
            OldRow { source: o.source.as_str().into(), on: on.collect::<Vec<_>>().join("; ").into(), note: fit.map(|f| format!(". {} fits by its name", to[f].path)).unwrap_or_default().into(), choice: choices[i] as i32 }
        };
        g.set_old_choices(view::strings(FIRST.iter().map(|s| s.to_string()).chain(to.iter().map(|s| format!("{}:{}", s.server, s.path)))));
        g.set_old(ModelRc::new(VecModel::from(old.iter().enumerate().map(row).collect::<Vec<_>>())));
        (self.moves.old, self.moves.to, self.moves.choices) = (old, to, choices);
        self.show_moves();
    }

    pub fn choose_old(&mut self, i: usize, choice: usize) {
        if let Some(c) = self.moves.choices.get_mut(i) {
            *c = choice;
            self.moves.touched = true;
        }
        self.show_moves();
    }

    pub fn move_old(&mut self) {
        let Some(w) = &self.main else { return };
        if self.moves.now.is_some() {
            return;
        }
        let g = w.global::<Servers>();
        let (force, rename) = (g.get_old_force(), g.get_old_rename());
        self.moves.force = force;
        let names: Vec<(String, String)> = self.servers().into_iter().map(|s| (s.target, s.name)).collect();
        let (mut waiting, mut results, mut forget) = (vec![], vec![], vec![]);
        // the folders in use on each server, with the ones that are made on the way
        let mut used: std::collections::BTreeMap<String, Vec<String>> = Default::default();
        for (o, c) in self.moves.old.iter().zip(&self.moves.choices) {
            let choice = match c {
                0 => continue,
                1 => Choice::Remove,
                i => match self.moves.to.get(i - FIRST.len()) {
                    Some(s) => Choice::To(s.clone()),
                    None => continue,
                },
            };
            for (k, n) in &o.on {
                if (&choice, n) == (&Choice::Remove, &Now::Off) {
                    forget.push(k.clone());
                    continue;
                }
                let folders = used.entry(k.server.clone()).or_insert_with(|| self.care.get(&k.server).and_then(Care::report).map(|r| r.mounts.iter().map(|m| m.target.clone()).collect()).unwrap_or_default());
                let line = results.len();
                let name = names.iter().find(|x| x.0 == k.server).map_or(k.server.clone(), |x| x.1.clone());
                let what = match &choice {
                    Choice::To(s) => format!("{} gets {}:{}", k.target, s.server, s.path),
                    _ => format!("{} comes off", k.target),
                };
                let none = *n == Now::Unknown;
                results.push((name, what.replace(r"\040", " "), none.then(|| Err("It did not answer yet. Open its page: Force Restart is there. Then come back here.".to_string()))));
                if none {
                    continue;
                }
                for d in moves::steps(k, *n, &choice, rename, folders) {
                    let job = match d {
                        Do::Remove(t) if force => Job::ForceRemove(t),
                        Do::Remove(t) => Job::Remove(t),
                        Do::Replace(t, s) => Job::Replace(t, s, force),
                        Do::Add(s) => {
                            folders.push(s.target());
                            Job::Add(s)
                        }
                    };
                    waiting.push(Move { line, server: k.server.clone(), job });
                }
            }
        }
        if !forget.is_empty() {
            self.settings.kept.retain(|k| !forget.contains(k));
            self.save();
        }
        // one server after another, not one share after another
        waiting.sort_by(|a, b| a.server.cmp(&b.server));
        (self.moves.waiting, self.moves.results) = (waiting.into(), results);
        self.next_move();
    }

    fn next_move(&mut self) {
        while let Some(m) = self.moves.waiting.pop_front() {
            let one = self.servers().into_iter().find(|s| s.target == m.server);
            let busy = self.care.get(&m.server).is_some_and(Care::is_busy);
            match one {
                Some(s) if !busy => {
                    let job = m.job.clone();
                    self.moves.now = Some(m);
                    return self.start_job(&s.id, s.vmid, job);
                }
                _ => self.move_ended(&m, Err(if busy { "It is busy with something else. Try again." } else { "It is not running any more." }.into())),
            }
        }
        // (what is left to do is shown under what was done)
        self.moves.touched = false;
        self.moves.old.clear();
        self.renew_old();
        self.show_servers();
    }

    /// Writes down how it went. What would come after it on the same server is only done if it can.
    fn move_ended(&mut self, m: &Move, done: Result<(), String>) {
        let more = self.moves.waiting.iter().any(|w| w.line == m.line);
        if let Err(why) = &done {
            let nobody = *why == crawlspace::core::ubuntu::why(None);
            let results = &mut self.moves.results;
            self.moves.waiting.retain(|w| {
                let stop = w.line == m.line || nobody && w.server == m.server;
                if stop {
                    results[w.line].2 = Some(Err(why.clone()));
                }
                !stop
            });
        }
        if done.is_err() || !more {
            self.moves.results[m.line].2 = Some(done);
        }
    }

    /// Called for every job that ended on a server.
    pub fn moved(&mut self, target: &str, job: &Job, done: &Result<(), String>) {
        let Some(m) = self.moves.now.take_if(|m| m.server == target && m.job == *job) else { return };
        self.move_ended(&m, done.clone());
        let note = self.care.get(target).and_then(Care::report).map(|r| r.note.clone()).unwrap_or_default();
        if done.is_ok() && !note.is_empty() {
            self.moves.results[m.line].1 += &format!(". {note}");
        }
        self.next_move();
    }

    pub fn show_moves(&self) {
        let Some(w) = &self.main else { return };
        let g = w.global::<Servers>();
        let now = self.moves.now.as_ref();
        let row = |(i, (name, what, done)): (usize, &(String, String, Option<Result<(), String>>))| {
            let (about, state, text) = match done {
                Some(Ok(())) => (what.clone(), 0, "Done"),
                Some(Err(why)) => (format!("{what}. {why}"), 2, "Not done"),
                None if now.is_some_and(|m| m.line == i) => (self.care.get(&now.unwrap().server).and_then(Care::step).unwrap_or(what.clone()), 1, "Working\u{2026}"),
                None => (what.clone(), 3, "Waiting"),
            };
            MovedRow { key: format!("{i} {name} {what}").into(), name: name.into(), about: about.into(), state, state_text: text.into() }
        };
        let rows: Vec<MovedRow> = self.moves.results.iter().enumerate().map(row).collect();
        if let Some(all) = view::renew(&g.get_moved(), rows, |a, b| a.key == b.key, |_, r| r) {
            g.set_moved(all);
        }
        let done = self.moves.results.iter().filter(|r| r.2.is_some()).count();
        g.set_move_note(format!("{done} of {} done. It goes on while you use other pages.", self.moves.results.len()).into());
        g.set_moving(now.is_some());
        g.set_old_ready(self.moves.choices.iter().any(|c| *c > 0));
    }

    /// Whether Proxmox may turn a server off and on, because it is stuck.
    pub fn is_stuck(&self, id: &str, c: &Care) -> bool {
        id != OWN && c.is_stuck()
    }
}
