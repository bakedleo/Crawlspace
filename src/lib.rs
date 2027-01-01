//! Crawlspace core: everything that does not touch Windows, so it can be unit-tested anywhere.

pub mod core {
    pub mod accounts;
    pub mod appearance;
    pub mod apps;
    pub mod arrange;
    pub mod backups;
    pub mod copies;
    pub mod create;
    pub mod hardware;
    pub mod health;
    pub mod history;
    pub mod pages;
    pub mod icon;
    pub mod keys;
    pub mod machines;
    pub mod moves;
    pub mod nas;
    pub mod pattern;
    pub mod problem;
    pub mod rights;
    pub mod settings;
    pub mod ssh;
    pub mod board;
    pub mod fleet;
    pub mod storage;
    pub mod starter;
    pub mod table;
    pub mod ubuntu;
    pub mod update;
    pub mod watch;
    pub mod sheet;
    pub mod weekly;
    pub mod work;
}

pub mod net {
    pub mod backups;
    pub mod copies;
    pub mod create;
    pub mod hardware;
    pub mod names;
    pub mod nas;
    pub mod proxmox;
    pub mod remove;
    pub mod tls;
    pub mod ubuntu;
    pub mod unifi;
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
