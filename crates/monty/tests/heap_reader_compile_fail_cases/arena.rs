//! Compiled outside `crate::heap` to check the privacy of the arena and typed IDs.

#[cfg(not(heap_reader_compile_fail_test_typed_heap_id))]
use crate::heap::Heap;
use crate::heap::HeapReader;
#[cfg(heap_reader_compile_fail_test_typed_heap_id)]
use crate::{
    heap::HeapId,
    types::{Bytes, List},
};

#[cfg(heap_reader_compile_fail_test_mutable_heap_field)]
fn mutable_heap_field(reader: &mut HeapReader<'_>) {
    let _: &mut Heap = reader.heap;
}

#[cfg(heap_reader_compile_fail_test_mutable_heap_deref)]
fn mutable_heap_deref(reader: &mut HeapReader<'_>) {
    let _: &mut Heap = reader;
}

#[cfg(heap_reader_compile_fail_test_typed_heap_id)]
fn typed_heap_id(reader: &HeapReader<'_>) {
    let _: HeapId<List> = HeapId::from_index(0);
    let _: HeapId<List> = reader.allocate_as(Bytes::new(vec![])).into_id();
}
