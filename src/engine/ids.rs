//! Distinct indices into the engine's compact vectors.

macro_rules! id {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(
            Debug,
            Clone,
            Copy,
            PartialEq,
            Eq,
            PartialOrd,
            Ord,
            Hash,
            serde::Serialize,
            serde::Deserialize,
        )]
        #[serde(transparent)]
        pub(crate) struct $name(u32);

        impl $name {
            pub(crate) fn new(index: usize) -> Self {
                Self(u32::try_from(index).expect("engine index fits in u32"))
            }

            pub(crate) fn get(self) -> usize {
                self.0 as usize
            }
        }
    };
}

id!(DefinitionId, "A definition among all files, in file order.");
id!(CodeId, "Module or function code, assigned by Project.");
id!(FileId, "A successfully parsed project file.");
id!(
    MemberId,
    "A name of the members of classes, assigned by Members."
);
id!(
    GroupId,
    "Definitions that are read together, assigned by Groups."
);
/// A class of the project. It is never zero, so that an optional one takes no more space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct ClassId(std::num::NonZeroU32);

impl ClassId {
    pub(super) fn new(index: usize) -> Self {
        Self(
            u32::try_from(index)
                .ok()
                .and_then(|i| i.checked_add(1))
                .and_then(std::num::NonZeroU32::new)
                .expect("fewer classes than u32::MAX"),
        )
    }
    pub(super) fn get(self) -> usize {
        (self.0.get() - 1) as usize
    }
}
