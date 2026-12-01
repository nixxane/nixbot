//! The server's death drop (pkdeath.go dropOnDeathInDoor: 5% of deaths, a bag slot) is logged.

use std::time::Instant;

use nix_native::{
    bot::Bot,
    profile::Profile,
    refs::{self, ItemFields, ItemRef, RefView},
    wire::Pos,
    world::{Slot, World},
};

#[test]
fn an_item_lost_at_death_is_logged() {
    let mut r = RefView::new(refs::empty());
    r.local.items.insert(7000, ItemRef { type_flags: 0x2C | (1 << 7), name: "Spear".into(), codename: "ITEM_CH_SPEAR_11_A".into(), params: [0; 4], fields: ItemFields { max_stack: 1, ..Default::default() } });
    let here = Pos { region: 23664, x: 200.0, y: 0.0, z: 900.0 };
    let mut w = World::default();
    w.me.gid = 1;
    w.me.pos = here;
    w.me.max_hp = 100;
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w.bag.insert(20, Slot { ref_id: 7000, qty: 1, ..Default::default() });
    let mut p = Profile::default();
    p.center = Some(here);
    let mut bot = Bot::new(p, here);
    w.me.dead = true;
    let _ = w.apply(0xB06D, &[1, 7, 20], &r);
    assert!(!w.bag.contains_key(&20));
    bot.tick(&w, &r, None, Instant::now());
    assert!(bot.events.iter().any(|e| e.contains("lost Spear (bag slot 20) on the ground at death")), "{:?}", bot.events);
}
