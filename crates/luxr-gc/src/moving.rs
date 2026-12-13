use crate::{Collector, GcRef, HandleError, ObjectStore};

/// 明示回収のたびに、到達可能性にかかわらず全本体を移す検証用の方針。
#[derive(Default)]
pub struct Moving;

impl Collector for Moving {
    fn collect(&mut self, store: &mut ObjectStore, _: &[GcRef]) -> Result<(), HandleError> {
        store.relocate_all()?;
        Ok(())
    }
}
