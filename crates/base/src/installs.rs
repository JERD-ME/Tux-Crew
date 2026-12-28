// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! What the app and its admin helper both know about new packages, and about where they come from.

/// The name that zypper gets for Packman.
pub const PACKMAN: &str = "packman";

/// Collections of packages that a distribution leaves out itself, which other people keep up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Collection {
    FusionFree,
    FusionNonfree,
    Packman,
}

impl Collection {
    pub const ALL: [Collection; 3] = [Collection::FusionFree, Collection::FusionNonfree, Collection::Packman];

    /// Also what dnf calls it.
    pub fn word(self) -> &'static str {
        match self {
            Collection::FusionFree => "rpmfusion-free",
            Collection::FusionNonfree => "rpmfusion-nonfree",
            Collection::Packman => PACKMAN,
        }
    }

    pub fn of(word: &str) -> Option<Collection> {
        Collection::ALL.into_iter().find(|c| c.word() == word)
    }
}
