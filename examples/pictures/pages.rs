// Each picture: its name, its size, and the clicks that lead there from a fresh demo.
fn pages() -> Vec<(&'static str, (u32, u32), Vec<Do>)> {
    vec![
        ("overview", BIG, vec![Page(10)]),
        ("machines", BIG, vec![Page(0)]),
        ("machines-small", SMALL, vec![Page(0)]),
        ("machine-summary", BIG, vec![Page(0), Open("machine attic/101")]),
        ("apps", BIG, vec![Page(11)]),
        ("storage", BIG, vec![Page(7)]),
        ("storage-pools", (1040, 900), vec![Page(19)]),
        ("storage-people", BIG, vec![Page(8)]),
        ("backups", BIG, vec![Page(12)]),
        ("backups-machines", BIG, vec![Page(20)]),
        ("updates", BIG, vec![Page(16)]),
        ("activity", BIG, vec![Page(17)]),
        ("settings-connections", BIG, vec![Page(2)]),
        ("settings-schedule", BIG, vec![Page(18)]),
        ("settings-new-machines", BIG, vec![Page(14)]),
        ("settings-notifications", BIG, vec![Page(15)]),
        ("settings-crawlspace", BIG, vec![Page(3)]),
    ]
}
