//! The Map's tile store: NIX Deck's minimap\ folder (PNGs, `.none` for open sea), shared.

use nix_native::fleet::Fleet;

#[tokio::test]
async fn tiles_come_from_nix_decks_folder_and_saved_ones_are_kept() {
    let dir = std::env::current_dir().unwrap().join("out").join("test-data").join("map");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("minimap")).unwrap();
    std::env::set_var("NIXDECK_DATA_DIR", &dir);
    let png = b"\x89PNG\r\n\x1a\nrest".to_vec();
    std::fs::write(dir.join("minimap").join("112x92.png"), &png).unwrap();
    std::fs::write(dir.join("minimap").join("100x86.none"), b"").unwrap();
    let fleet = Fleet::new("https://example.invalid").unwrap();
    let t = fleet.map_tile(112, 92).await.unwrap();
    assert_eq!(t["png"], "iVBORw0KGgpyZXN0");
    assert_eq!(fleet.map_tile(100, 86).await.unwrap()["missing"], true);
    // A tile the deck decoded is saved as NIX Deck saves them.
    fleet.save_map_tile(113, 92, "data:image/png;base64,iVBORw0KGgpyZXN0").unwrap();
    assert_eq!(std::fs::read(dir.join("minimap").join("113x92.png")).unwrap(), png);
    assert!(fleet.save_map_tile(113, 93, "aGVsbG8=").is_err(), "not a PNG");
}
