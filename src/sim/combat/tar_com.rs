//! Attack target (`TarCom`) component state owned by `vera20k-sim-world`.

use crate::sim::authority_tokens::NameNote;
use crate::sim::combat::TargetKind;

/// The object or cell a techno attacks, or nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TarCom {
    target: Option<TargetKind>,
    #[serde(skip)]
    force_order: bool,
}

impl TarCom {
    pub fn is_force_order(self) -> bool {
        self.force_order
    }
    pub fn mark_force_order(&mut self, id: u64) {
        self.force_order = self.target == Some(TargetKind::Entity(id));
    }

    /// The held target: an object by stable id, or a cell.
    pub const fn target(self) -> Option<TargetKind> {
        self.target
    }

    /// Store `target` after caller admission and name-tracking note.
    pub fn set(&mut self, target: Option<TargetKind>, _: NameNote) {
        if self.target != target {
            self.force_order = false;
        }
        self.target = target;
    }

    /// Install a fixture's target without setter side effects.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_for_test(&mut self, target: Option<TargetKind>) {
        self.set(target, NameNote::fixture());
    }
}
