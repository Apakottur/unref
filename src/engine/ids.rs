//! Distinct indices into the engine's compact vectors.

macro_rules! id {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
        #[serde(transparent)]
        pub(crate) struct $name(u32);

        // Keep the usize hash used by existing semantic cache keys.
        impl std::hash::Hash for $name {
            fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
                self.get().hash(state);
            }
        }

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
// An optional class id replaces the old u32 sentinel without growing its vector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct ClassId(std::num::NonZeroU32);

impl std::hash::Hash for ClassId {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.get().hash(state);
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::hash::{Hash, Hasher};
    use twox_hash::XxHash3_64;

    #[test]
    fn compact_ids_and_class_sentinel() {
        assert_eq!(size_of::<FileId>(), 4);
        assert_eq!(size_of::<DefinitionId>(), 4);
        assert_eq!(size_of::<CodeId>(), 4);
        assert_eq!(size_of::<Option<ClassId>>(), 4);
        for index in [0, 1, u32::MAX as usize - 1] {
            let class = ClassId::new(index);
            assert_eq!(class.get(), index);
            let mut old = XxHash3_64::new();
            let mut new = XxHash3_64::new();
            index.hash(&mut old);
            class.hash(&mut new);
            assert_eq!(old.finish(), new.finish());
            assert_eq!(FileId::new(index).get(), index);
            assert_eq!(DefinitionId::new(index).get(), index);
            assert_eq!(CodeId::new(index).get(), index);
        }
    }

    #[test]
    fn file_ids_preserve_cache_hashes_and_encoding() {
        for index in [0, 1, 127, 128, 16_384, u32::MAX as usize] {
            let id = FileId::new(index);
            let mut old = XxHash3_64::new();
            let mut new = XxHash3_64::new();
            index.hash(&mut old);
            id.hash(&mut new);
            assert_eq!(old.finish(), new.finish());
            let bytes = postcard::to_allocvec(&index).unwrap();
            assert_eq!(postcard::to_allocvec(&id).unwrap(), bytes);
            assert_eq!(postcard::from_bytes::<FileId>(&bytes).unwrap(), id);
        }
    }
}
