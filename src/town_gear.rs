//! Leveling's gear purchases for a visit to a town (leveling.rs gear_plan).

use crate::{
    leveling::GearBuy,
    loot,
    town::{Ctx, ItemRules},
};

/// What to buy on this visit.
#[derive(Default)]
pub struct GearShopping {
    pub buys: Vec<GearBuy>,
    /// Gold kept back.
    pub reserve: u64,
    /// The old piece is sold back.
    pub sell_old: bool,
}

impl GearShopping {
    /// This piece was bought for the character, or will be: it is worn, never sold.
    pub fn wants(&self, ref_id: u32) -> bool {
        self.buys.iter().any(|g| g.ref_id == ref_id)
    }
}

/// A replaced piece may be sold back: ordinary plain gear the merchant buys, with no seal and no item
/// rule other than "sell".
pub fn may_sell_back(c: &Ctx, ref_id: u32) -> bool {
    c.refs.item(ref_id).is_some_and(|i| {
        ItemRules::plain_gear(i)
            && i.fields.can_sell != Some(0)
            && loot::seal_tier(&i.codename) == 0
            && !c.rules.kept(ref_id, i)
            && c.rules.act(ref_id).is_none_or(|a| a == "sell")
    })
}
