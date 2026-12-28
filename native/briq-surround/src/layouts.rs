//! Speaker layouts for the spatial player: one canonical universe of
//! positions, and per layout the decoder channels in OpenJOC's order mapped
//! to universe slots. The first twelve slots keep their historical indices
//! and names, so saved per-channel settings carry over unchanged.
//!
//! The spatial worker includes this file by `#[path]`, like `fold.rs`:
//! separate binaries cannot depend on each other without mixing their
//! `extern "C"` exports.

/// One position: display name and direction in degrees (azimuth signed,
/// negative = left, as the player's visualiser uses).
pub struct SpeakerDef {
    pub name: &'static str,
    pub az: f64,
    pub el: f64,
}

/// The subwoofer slots and the centre slot, in universe indices.
pub const CENTRE: usize = 2;
pub const LFE: usize = 3;
pub const LFE2: usize = 19;

pub fn is_lfe(slot: usize) -> bool {
    slot == LFE || slot == LFE2
}

/// All positions any supported layout uses. Directions follow OpenJOC's
/// virtual speakers and, for 22.2, the BS.2051 midpoints its preset uses.
pub const UNIVERSE: &[SpeakerDef] = &[
    SpeakerDef { name: "FL", az: -45.0, el: 0.0 },
    SpeakerDef { name: "FR", az: 45.0, el: 0.0 },
    SpeakerDef { name: "C", az: 0.0, el: 0.0 },
    SpeakerDef { name: "LFE", az: 0.0, el: 0.0 },
    SpeakerDef { name: "SL", az: -90.0, el: 0.0 },
    SpeakerDef { name: "SR", az: 90.0, el: 0.0 },
    SpeakerDef { name: "RL", az: -135.0, el: 0.0 },
    SpeakerDef { name: "RR", az: 135.0, el: 0.0 },
    SpeakerDef { name: "TFL", az: -45.0, el: 35.0 },
    SpeakerDef { name: "TFR", az: 45.0, el: 35.0 },
    SpeakerDef { name: "TBL", az: -135.0, el: 35.0 },
    SpeakerDef { name: "TBR", az: 135.0, el: 35.0 },
    SpeakerDef { name: "Lw", az: -55.88, el: 0.0 },
    SpeakerDef { name: "Rw", az: 55.88, el: 0.0 },
    SpeakerDef { name: "Ltm", az: -90.0, el: 45.0 },
    SpeakerDef { name: "Rtm", az: 90.0, el: 45.0 },
    SpeakerDef { name: "FLc", az: -26.25, el: 0.0 },
    SpeakerDef { name: "FRc", az: 26.25, el: 0.0 },
    SpeakerDef { name: "BC", az: 180.0, el: 0.0 },
    SpeakerDef { name: "LFE2", az: 0.0, el: 0.0 },
    SpeakerDef { name: "BL", az: -122.5, el: 0.0 },
    SpeakerDef { name: "BR", az: 122.5, el: 0.0 },
    SpeakerDef { name: "TpFL", az: -52.5, el: 37.5 },
    SpeakerDef { name: "TpFR", az: 52.5, el: 37.5 },
    SpeakerDef { name: "TpFC", az: 0.0, el: 37.5 },
    SpeakerDef { name: "TpC", az: 0.0, el: 90.0 },
    SpeakerDef { name: "TpBL", az: -122.5, el: 37.5 },
    SpeakerDef { name: "TpBR", az: 122.5, el: 37.5 },
    SpeakerDef { name: "TpSiL", az: -90.0, el: 37.5 },
    SpeakerDef { name: "TpSiR", az: 90.0, el: 37.5 },
    SpeakerDef { name: "TpBC", az: 180.0, el: 37.5 },
    SpeakerDef { name: "BtFC", az: 0.0, el: -22.5 },
    SpeakerDef { name: "BtFL", az: -52.5, el: -22.5 },
    SpeakerDef { name: "BtFR", az: 52.5, el: -22.5 },
];

/// Number of universe slots.
pub const SLOTS: usize = UNIVERSE.len();

/// A decoder layout: its name (the settings value), its OpenJOC WASM code,
/// and its channels in decoder order as universe slots.
pub struct Layout {
    pub name: &'static str,
    pub code: u32,
    pub channels: &'static [u8],
}

impl Layout {
    /// Fold index of the centre channel, or `usize::MAX` when there is none.
    pub fn fold_centre(&self) -> usize {
        self.channels.iter().position(|&u| u as usize == CENTRE).unwrap_or(usize::MAX)
    }

    /// Fold indices of the LFE channels, in channel order.
    pub fn fold_lfes(&self) -> Vec<usize> {
        self.channels.iter().enumerate().filter(|(_, &u)| is_lfe(u as usize)).map(|(i, _)| i).collect()
    }

    /// Universe slots of the full-range channels, in channel order.
    pub fn full_range(&self) -> Vec<usize> {
        self.channels.iter().map(|&u| u as usize).filter(|&u| !is_lfe(u)).collect()
    }
}

/// Every layout the OpenJOC bridge renders discretely (codes 0..=12).
pub const LAYOUTS: &[Layout] = &[
    Layout { name: "5.1", code: 0, channels: &[0, 1, 2, 3, 4, 5] },
    Layout { name: "7.1", code: 1, channels: &[0, 1, 2, 3, 6, 7, 4, 5] },
    Layout { name: "5.1.4", code: 2, channels: &[0, 1, 2, 3, 4, 5, 8, 9, 10, 11] },
    Layout { name: "7.1.4", code: 3, channels: &[0, 1, 2, 3, 6, 7, 4, 5, 8, 9, 10, 11] },
    Layout { name: "9.1.4", code: 4, channels: &[0, 1, 2, 3, 6, 7, 4, 5, 12, 13, 8, 9, 10, 11] },
    Layout {
        name: "22.2",
        code: 5,
        channels: &[0, 1, 2, 3, 20, 21, 16, 17, 18, 19, 4, 5, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33],
    },
    Layout { name: "2.0", code: 6, channels: &[0, 1] },
    Layout { name: "9.1.6", code: 7, channels: &[0, 1, 2, 3, 6, 7, 4, 5, 12, 13, 8, 9, 14, 15, 10, 11] },
    Layout { name: "5.1.2", code: 8, channels: &[0, 1, 2, 3, 4, 5, 8, 9] },
    Layout { name: "7.1.2", code: 9, channels: &[0, 1, 2, 3, 6, 7, 4, 5, 8, 9] },
    Layout { name: "7.1.6", code: 10, channels: &[0, 1, 2, 3, 6, 7, 4, 5, 8, 9, 14, 15, 10, 11] },
    Layout { name: "9.1", code: 11, channels: &[0, 1, 2, 3, 6, 7, 4, 5, 12, 13] },
    Layout { name: "9.1.2", code: 12, channels: &[0, 1, 2, 3, 6, 7, 4, 5, 12, 13, 14, 15] },
];

pub fn by_name(name: &str) -> Option<&'static Layout> {
    LAYOUTS.iter().find(|l| l.name == name)
}

pub fn by_code(code: u32) -> Option<&'static Layout> {
    LAYOUTS.iter().find(|l| l.code == code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_consistent() {
        assert_eq!(UNIVERSE.len(), 34);
        assert_eq!(LAYOUTS.len(), 13);
        let mut codes: Vec<u32> = LAYOUTS.iter().map(|l| l.code).collect();
        codes.sort_unstable();
        assert_eq!(codes, (0..13).collect::<Vec<_>>());
        for l in LAYOUTS {
            let mut seen = Vec::new();
            for &u in l.channels {
                assert!((u as usize) < UNIVERSE.len(), "{}: slot {u}", l.name);
                assert!(!seen.contains(&u), "{}: slot {u} twice", l.name);
                seen.push(u);
            }
            assert_eq!(by_name(l.name).unwrap().code, l.code);
            assert_eq!(by_code(l.code).unwrap().name, l.name);
        }
        // Channel counts of the names.
        let count = |n: &str| by_name(n).unwrap().channels.len();
        assert_eq!((count("2.0"), count("5.1"), count("7.1.4"), count("9.1.4"), count("9.1.6"), count("22.2")), (2, 6, 12, 14, 16, 24));
        // Only 2.0 has neither centre nor LFE; 22.2 has two LFEs at fold 3 and 9.
        assert_eq!(by_name("2.0").unwrap().fold_centre(), usize::MAX);
        assert!(by_name("2.0").unwrap().fold_lfes().is_empty());
        assert_eq!(by_name("22.2").unwrap().fold_lfes(), vec![3, 9]);
        assert_eq!(by_name("22.2").unwrap().fold_centre(), 2);
        for l in LAYOUTS {
            if l.name != "2.0" && l.name != "22.2" {
                assert_eq!(l.fold_centre(), 2, "{}", l.name);
                assert_eq!(l.fold_lfes(), vec![3], "{}", l.name);
            }
        }
    }
}
