use super::*;
use std::path::PathBuf;

fn put(bytes: &mut [u8], offset: usize, value: u32) { bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes()); }

fn fixture() -> Vec<u8> {
    let mut bytes = vec![0; 2048];
    bytes[..2].copy_from_slice(&0x5a4d_u16.to_le_bytes());
    put(&mut bytes, 60, 128);
    put(&mut bytes, 128, 0x4550);
    bytes[132..134].copy_from_slice(&0x8664_u16.to_le_bytes());
    bytes[134..136].copy_from_slice(&1_u16.to_le_bytes());
    bytes[148..150].copy_from_slice(&240_u16.to_le_bytes());
    bytes[150..152].copy_from_slice(&0x2002_u16.to_le_bytes());
    bytes[152..154].copy_from_slice(&0x20b_u16.to_le_bytes());
    put(&mut bytes, 260, 16);
    put(&mut bytes, 400, 1536);
    put(&mut bytes, 404, 4096);
    put(&mut bytes, 408, 1536);
    put(&mut bytes, 412, 512);
    put(&mut bytes, 272, 4096);
    put(&mut bytes, 276, 40);
    put(&mut bytes, 512, 4992);
    put(&mut bytes, 524, 4224);
    bytes[640..653].copy_from_slice(b"KERNEL32.dll\0");
    put(&mut bytes, 368, 4352);
    put(&mut bytes, 372, 64);
    put(&mut bytes, 768, 1);
    put(&mut bytes, 772, 4480);
    bytes[896..908].copy_from_slice(b"delayed.dll\0");
    put(&mut bytes, 264, 4608);
    put(&mut bytes, 268, 256);
    put(&mut bytes, 1044, 1);
    put(&mut bytes, 1052, 4864);
    put(&mut bytes, 1280, 4672);
    bytes[1088..1102].copy_from_slice(b"forwarded.#17\0");
    bytes
}

fn manifest_fixture(entries: &[(u16, u16, &[u8])]) -> Vec<u8> {
    let mut bytes = fixture();
    let base = 2048_usize;
    let rva = 5632_u32;
    let mut groups = std::collections::BTreeMap::<u16, Vec<(u16, &[u8])>>::new();
    for (id, language, data) in entries { groups.entry(*id).or_default().push((*language, *data)); }
    let mut size = 40 + groups.len() * 8;
    for languages in groups.values() { size += 16 + languages.len() * 24; }
    let mut data_offset = size;
    for (_, _, data) in entries { size += (data.len() + 3) & !3; }
    bytes.resize(base + size, 0);
    let section_size = (bytes.len() - 512) as u32;
    put(&mut bytes, 400, section_size);
    put(&mut bytes, 408, section_size);
    put(&mut bytes, 280, rva);
    put(&mut bytes, 284, size as u32);
    bytes[base + 14..base + 16].copy_from_slice(&1_u16.to_le_bytes());
    put(&mut bytes, base + 16, 24);
    put(&mut bytes, base + 20, 0x80000018);
    bytes[base + 38..base + 40].copy_from_slice(&(groups.len() as u16).to_le_bytes());
    let mut directory = 40 + groups.len() * 8;
    for (index, (id, languages)) in groups.iter().enumerate() {
        put(&mut bytes, base + 40 + index * 8, *id as u32);
        put(&mut bytes, base + 44 + index * 8, directory as u32 | 0x80000000);
        bytes[base + directory + 14..base + directory + 16].copy_from_slice(&(languages.len() as u16).to_le_bytes());
        let mut leaf = directory + 16 + languages.len() * 8;
        for (index, (language, data)) in languages.iter().enumerate() {
            put(&mut bytes, base + directory + 16 + index * 8, *language as u32);
            put(&mut bytes, base + directory + 20 + index * 8, leaf as u32);
            put(&mut bytes, base + leaf, rva + data_offset as u32);
            put(&mut bytes, base + leaf + 4, data.len() as u32);
            bytes[base + data_offset..base + data_offset + data.len()].copy_from_slice(data);
            data_offset += (data.len() + 3) & !3;
            leaf += 16;
        }
        directory = leaf;
    }
    bytes
}

#[test]
fn install_pe_collects_normal_delay_and_export_forwarder_dependencies_without_loading_any_image() {
    let result = dependencies(&fixture()).unwrap();
    assert!(result.dll);
    assert_eq!(result.names, BTreeSet::from(["kernel32.dll".into(), "delayed.dll".into(), "forwarded.dll".into()]));
    for name in ["api-ms-win-core-synch-l1-2-0.dll", "ext-ms-win-test-l1-1-0.dll"] { assert!(api_contract(name)); }
    for name in ["api-ms-win-.dll", "api-ms-win-test/foreign.dll", "api-ms-win-test.dll.local", "arbitrary.dll"] { assert!(!api_contract(name)); }
}

#[test]
fn install_pe_rejects_truncated_ambiguous_managed_unterminated_and_path_imports() {
    let original = fixture();
    for length in [0, 1, 63, 127, 151, 391, 511, 640, 1088] { assert!(dependencies(&original[..length]).is_err()); }
    for (offset, value) in [(60, u32::MAX), (128, 0), (132, 0x14c), (260, 17), (368, u32::MAX), (372, 31), (524, 0), (768, 0), (1052, u32::MAX), (376, 4096)] {
        let mut bytes = original.clone();
        put(&mut bytes, offset, value);
        assert!(dependencies(&bytes).is_err(), "offset={offset}");
    }
    let mut bytes = original.clone();
    bytes[640..654].copy_from_slice(b"..\\foreign.dll");
    assert!(dependencies(&bytes).is_err());
    let mut bytes = original.clone();
    put(&mut bytes, 276, 20);
    assert!(dependencies(&bytes).is_err());
    let mut bytes = original.clone();
    put(&mut bytes, 268, 70);
    assert!(dependencies(&bytes).is_err());
    let mut bytes = original.clone();
    bytes[134..136].copy_from_slice(&2_u16.to_le_bytes());
    put(&mut bytes, 440, 512);
    put(&mut bytes, 444, 4096);
    put(&mut bytes, 448, 512);
    put(&mut bytes, 452, 512);
    assert!(dependencies(&bytes).is_err());
    let mut bytes = original.clone();
    bytes[640] = 0xeb;
    assert!(dependencies(&bytes).is_err());
    let mut bytes = original.clone();
    bytes[1088..1110].fill(b'x');
    assert!(dependencies(&bytes).is_err());
}

#[test]
fn install_pe_reads_genuine_windows_and_test_images_without_executing_or_loading_them() {
    let image = std::fs::read(std::env::current_exe().unwrap()).unwrap();
    let result = dependencies(&image).unwrap();
    assert!(!result.dll);
    assert!(result.names.contains("kernel32.dll"));
    let command = std::fs::read(PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/cmd.exe")).unwrap();
    assert!(!dependencies(&command).unwrap().dll);
}

#[test]
fn install_pe_extracts_exact_numeric_manifest_ids_languages_and_bytes_without_xml_or_loader_execution() {
    let bytes = manifest_fixture(&[(1, 0, b"first"), (1, 1033, b"second"), (2, 1033, b"third")]);
    let result = dependencies(&bytes).unwrap();
    assert_eq!(result.manifests.len(), 3);
    for (actual, (id, language, bytes)) in result.manifests.iter().zip([(1, 0, b"first".as_slice()), (1, 1033, b"second".as_slice()), (2, 1033, b"third".as_slice())]) {
        assert_eq!((actual.id, actual.language, actual.bytes.as_slice()), (id, language, bytes));
    }
    assert!(dependencies(&fixture()).unwrap().manifests.is_empty());
}

#[test]
fn install_pe_manifest_resources_reject_cycles_aliases_named_ids_duplicate_languages_and_out_of_directory_data() {
    let original = manifest_fixture(&[(1, 1033, b"passive-manifest")]);
    for (offset, value) in [(280, 0), (284, 15), (284, u32::MAX), (2060, 513 << 16), (2064, 0x10018), (2068, 24),
        (2068, 0x80000000), (2092, 0x80000018), (2092, 0x80000031), (2112, 0x10009),
        (2116, 0x80000000), (2120, 5632), (2120, 5631), (2120, 5656), (2124, 0), (2124, 65537),
        (2128, 65001), (2132, 1)] {
        let mut bytes = original.clone();
        put(&mut bytes, offset, value);
        assert!(dependencies(&bytes).is_err(), "offset={offset},value={value}");
    }
    let mut bytes = original.clone();
    put(&mut bytes, 284, 100);
    assert!(dependencies(&bytes).is_err());
    for offset in [2086, 2110] {
        let mut bytes = original.clone();
        bytes[offset..offset + 2].fill(0);
        assert!(dependencies(&bytes).is_err());
    }
    let mut bytes = original.clone();
    bytes[2062..2064].copy_from_slice(&2_u16.to_le_bytes());
    put(&mut bytes, 2072, 24);
    put(&mut bytes, 2076, 0x80000018);
    assert!(dependencies(&bytes).is_err());
    for offset in [2084, 2108] {
        let mut bytes = original.clone();
        bytes[offset..offset + 2].copy_from_slice(&1_u16.to_le_bytes());
        assert!(dependencies(&bytes).is_err());
    }
    let duplicate = manifest_fixture(&[(1, 1033, b"first"), (1, 1033, b"second")]);
    assert!(dependencies(&duplicate).is_err());
    let unordered = manifest_fixture(&[(1, 1033, b"first"), (1, 0, b"second")]);
    assert!(dependencies(&unordered).is_err());
    let mut shared = manifest_fixture(&[(1, 0, b"first"), (1, 1033, b"second")]);
    put(&mut shared, 2124, 80);
    assert!(dependencies(&shared).is_err());
}

#[test]
fn install_pe_manifest_resources_enforce_count_size_and_total_byte_budgets() {
    let small = (1..=33).map(|id| (id, 1033, b"x".as_slice())).collect::<Vec<_>>();
    assert!(dependencies(&manifest_fixture(&small)).is_err());
    let large = vec![b'x'; 65536];
    let maximum = (1..=16).map(|id| (id, 1033, large.as_slice())).collect::<Vec<_>>();
    assert_eq!(dependencies(&manifest_fixture(&maximum)).unwrap().manifests.len(), 16);
    let excess = (1..=17).map(|id| (id, 1033, large.as_slice())).collect::<Vec<_>>();
    assert!(dependencies(&manifest_fixture(&excess)).is_err());
}
