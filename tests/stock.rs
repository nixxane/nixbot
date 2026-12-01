//! Stock files (stock.rs) in a scratch folder (NIXDECK_DATA_DIR): the bag and pet written in
//! NIX Deck's StockIndex format, a storage seen earlier kept, and every row read back.

use nix_native::{
    refs::{self, ItemFields, ItemRef, RefView},
    stock,
    world::{Pet, Slot, Storage, World},
};
use serde_json::json;

#[test]
fn stock_files_round_trip() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("stock-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    // SAFETY: the only test in this binary.
    unsafe { std::env::set_var("NIXDECK_DATA_DIR", &dir) };

    let mut refs = RefView::new(refs::empty());
    let item = |name: &str, codename: &str| ItemRef { type_flags: 0, name: name.into(), codename: codename.into(), params: [0; 4], fields: ItemFields::default() };
    refs.local.items.insert(1, item("Blue Girin Horn Lamellar", "ITEM_CH_LIGHT_09_BA_C_RARE"));
    refs.local.items.insert(2, item("HP Recovery Potion (X-Large)", "ITEM_ETC_HP_POTION_05"));
    refs.local.icons.insert(1, r"item\china\light_09_ba.ddj".into());
    let mut w = World::default();
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w.me.gold = 123_456;
    w.bag.insert(1, Slot { ref_id: 1, qty: 1, plus: 5, ..Default::default() });
    w.bag.insert(14, Slot { ref_id: 2, qty: 250, ..Default::default() });
    let mut pet = Pet { capacity: 56, ..Default::default() };
    pet.bag.insert(0, Slot { ref_id: 1, qty: 1, ..Default::default() });
    w.pets.insert(900, pet);

    // A storage seen in an earlier session stays in the file.
    let mut earlier = World::default();
    earlier.storage = Some(Storage { npc: 5, capacity: 150, items: [(3u8, Slot { ref_id: 2, qty: 1000, ..Default::default() })].into(), open: false });
    stock::write("lanternOak", "lanternOak", stock::bag(&earlier, &refs), stock::storage(&earlier, &refs)).unwrap();
    stock::write("lanternOak", "lanternOak", stock::bag(&w, &refs), stock::storage(&w, &refs)).unwrap();

    let all = stock::load_all();
    let rows = all["rows"].as_array().unwrap();
    let find = |place: &str, slot: u64| rows.iter().find(|r| r["where"] == place && r["slot"] == slot).cloned();
    let worn = find("Worn", 1).expect("worn gear");
    assert_eq!((worn["name"].as_str(), worn["plus"].as_u64(), worn["quality"].as_str()), (Some("Blue Girin Horn Lamellar"), Some(5), Some("sun")));
    assert_eq!(find("Bag", 14).unwrap()["quantity"], 250);
    assert_eq!(find("Pet", 0).unwrap()["name"], "Blue Girin Horn Lamellar");
    assert_eq!(find("Storage", 3).unwrap()["quantity"], 1000, "the earlier storage is kept");
    let c = &all["characters"][0];
    assert_eq!((c["character"].as_str(), c["storageUsed"].as_u64(), c["storageCapacity"].as_u64()), (Some("lanternOak"), Some(1), Some(150)));
    // The file is in StockIndex's format (character, account, bag.takenAt/equipment/items, storage).
    let file = std::fs::read_dir(dir.join("headless").join("stock")).unwrap().next().unwrap().unwrap().path();
    let doc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    assert_eq!(doc["bag"]["gold"], json!("123456"));
    assert_eq!(doc["bag"]["items"][0]["icon"], r"item\china\light_09_ba.ddj");
    assert!(doc["bag"]["takenAt"].as_u64().unwrap() > 1_700_000_000_000);
    let _ = std::fs::remove_dir_all(&dir);
}
