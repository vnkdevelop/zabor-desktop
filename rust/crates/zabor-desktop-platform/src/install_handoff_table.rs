use super::*;
use windows::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READWRITE, UnmapViewOfFile};

const HEADER: usize = 16;
const SIZE: usize = HEADER + (4 + MAX_FILES + MAX_SNAPSHOT_PINS) * 8;
const MAGIC: &[u8; 8] = b"ZABORHP1";

pub(super) struct View(MEMORY_MAPPED_VIEW_ADDRESS);

impl View {
    pub(super) fn open(handle: HANDLE, access: windows::Win32::System::Memory::FILE_MAP) -> Result<Self, &'static str> {
        let view = unsafe { MapViewOfFile(handle, access, 0, 0, SIZE) };
        if view.Value.is_null() { return Err(FAILURE); }
        Ok(Self(view))
    }
}

impl Drop for View {
    fn drop(&mut self) { unsafe { let _ = UnmapViewOfFile(self.0); } }
}

pub(super) fn publish(handles: &[OwnedHandle], transport: usize, snapshot: usize) -> Result<OwnedHandle, &'static str> {
    if transport == 0 || transport > MAX_FILES || snapshot > MAX_SNAPSHOT_PINS || handles.len() != 4 + transport + snapshot { return Err(FAILURE); }
    let mapping = unsafe { CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, 0, SIZE as u32, PCWSTR::null()) }.map_err(|_| FAILURE)?;
    let mapping = unsafe { OwnedHandle::from_raw_handle(mapping.0) };
    let view = View::open(native(&mapping), FILE_MAP_WRITE)?;
    let bytes = unsafe { std::slice::from_raw_parts_mut(view.0.Value.cast::<u8>(), SIZE) };
    bytes.fill(0);
    bytes[..8].copy_from_slice(MAGIC);
    bytes[8..12].copy_from_slice(&(transport as u32).to_le_bytes());
    bytes[12..16].copy_from_slice(&(snapshot as u32).to_le_bytes());
    for (chunk, handle) in bytes[HEADER..].as_chunks_mut::<8>().0.iter_mut().zip(handles) {
        chunk.copy_from_slice(&(handle.as_raw_handle() as usize as u64).to_le_bytes());
    }
    drop(view);
    duplicate(native(&mapping), FILE_MAP_READ.0, true)
}

fn inherited(handle: HANDLE) -> Result<(), &'static str> {
    let mut flags = 0;
    unsafe { GetHandleInformation(handle, &mut flags) }.map_err(|_| FAILURE)?;
    if flags & HANDLE_FLAG_INHERIT.0 == 0 { return Err(FAILURE); }
    Ok(())
}

fn handle_value(value: u64) -> Result<usize, &'static str> {
    usize::try_from(value).ok().filter(|value| *value > 4 && *value <= isize::MAX as usize).ok_or(FAILURE)
}

fn decode(bytes: &[u8], mapping: usize) -> Result<(Vec<usize>, usize), &'static str> {
    if bytes.len() != SIZE || &bytes[..8] != MAGIC { return Err(FAILURE); }
    let transport = u32::from_le_bytes(bytes[8..12].try_into().map_err(|_| FAILURE)?) as usize;
    let snapshot = u32::from_le_bytes(bytes[12..16].try_into().map_err(|_| FAILURE)?) as usize;
    if transport == 0 || transport > MAX_FILES || snapshot > MAX_SNAPSHOT_PINS { return Err(FAILURE); }
    let end = HEADER + (4 + transport + snapshot) * 8;
    if bytes[end..].iter().any(|byte| *byte != 0) { return Err(FAILURE); }
    let mut distinct = std::collections::BTreeSet::from([mapping]);
    let mut values = Vec::new();
    for chunk in bytes[HEADER..end].as_chunks::<8>().0 {
        let value = handle_value(u64::from_le_bytes(*chunk))?;
        if !distinct.insert(value) { return Err(FAILURE); }
        values.push(value);
    }
    Ok((values, transport))
}

pub(super) fn receive(descriptor: &str) -> Result<(Vec<OwnedHandle>, usize), &'static str> {
    if descriptor.len() > MAX_DESCRIPTOR { return Err(FAILURE); }
    let value = descriptor.strip_prefix("1:").ok_or(FAILURE)?;
    let parsed = handle_value(value.parse::<u64>().map_err(|_| FAILURE)?)?;
    if value != parsed.to_string() { return Err(FAILURE); }
    let handle = HANDLE(parsed as *mut std::ffi::c_void);
    inherited(handle)?;
    let mapping = unsafe { OwnedHandle::from_raw_handle(handle.0) };
    let view = View::open(native(&mapping), FILE_MAP_READ)?;
    let bytes = unsafe { std::slice::from_raw_parts(view.0.Value.cast::<u8>(), SIZE) };
    let (values, transport) = decode(bytes, parsed)?;
    drop(view);
    let handles = values.into_iter().map(|value| HANDLE(value as *mut std::ffi::c_void)).collect::<Vec<_>>();
    for handle in &handles { inherited(*handle)?; }
    Ok((handles.into_iter().map(|handle| unsafe { OwnedHandle::from_raw_handle(handle.0) }).collect(), transport))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_table_bounds_version_counts_distinct_handles_and_unlisted_tail_before_ownership() {
        let mut bytes = vec![0; SIZE];
        bytes[..8].copy_from_slice(MAGIC);
        bytes[8..12].copy_from_slice(&1_u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&(MAX_SNAPSHOT_PINS as u32).to_le_bytes());
        for (index, chunk) in bytes[HEADER..HEADER + (5 + MAX_SNAPSHOT_PINS) * 8].as_chunks_mut::<8>().0.iter_mut().enumerate() {
            chunk.copy_from_slice(&(8_u64 + index as u64 * 4).to_le_bytes());
        }
        assert_eq!(decode(&bytes, 100_000).unwrap().0.len(), 5 + MAX_SNAPSHOT_PINS);
        for (range, changed) in [(0..8, b"ZABORHP2".to_vec()), (8..12, 0_u32.to_le_bytes().to_vec()),
            (8..12, (MAX_FILES as u32 + 1).to_le_bytes().to_vec()), (12..16, (MAX_SNAPSHOT_PINS as u32 + 1).to_le_bytes().to_vec()),
            (16..24, 0_u64.to_le_bytes().to_vec()), (16..24, 100_000_u64.to_le_bytes().to_vec()),
            (24..32, 8_u64.to_le_bytes().to_vec()), (SIZE - 8..SIZE, 1_u64.to_le_bytes().to_vec())] {
            let mut invalid = bytes.clone();
            invalid[range].copy_from_slice(&changed);
            assert!(decode(&invalid, 100_000).is_err());
        }
        assert!(decode(&bytes[..SIZE - 1], 100_000).is_err());
    }
}
