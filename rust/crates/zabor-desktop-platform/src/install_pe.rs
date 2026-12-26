use std::collections::BTreeSet;

const FAILURE: &str = "private-update-helper-pe-rejected";

pub struct Dependencies {
    pub dll: bool,
    pub names: BTreeSet<String>,
    pub manifests: Vec<EmbeddedManifest>,
}

pub struct EmbeddedManifest {
    pub id: u16,
    pub language: u16,
    pub bytes: Vec<u8>,
}

struct Section {
    rva: u32,
    size: u32,
    extent: u32,
    offset: u32,
}

struct Image<'a> {
    bytes: &'a [u8],
    sections: Vec<Section>,
}

struct Resources<'a> {
    bytes: &'a [u8],
    rva: u32,
    ranges: Vec<(usize, usize)>,
    remaining: usize,
}

fn slice(bytes: &[u8], offset: usize, length: usize) -> Result<&[u8], &'static str> {
    bytes.get(offset..offset.checked_add(length).ok_or(FAILURE)?).ok_or(FAILURE)
}

fn word(bytes: &[u8], offset: usize) -> Result<u16, &'static str> {
    Ok(u16::from_le_bytes(slice(bytes, offset, 2)?.try_into().map_err(|_| FAILURE)?))
}

fn dword(bytes: &[u8], offset: usize) -> Result<u32, &'static str> {
    Ok(u32::from_le_bytes(slice(bytes, offset, 4)?.try_into().map_err(|_| FAILURE)?))
}

pub fn api_contract(name: &str) -> bool {
    let Some(name) = name.strip_suffix(".dll") else { return false; };
    let suffix = name.strip_prefix("api-ms-win-").or_else(|| name.strip_prefix("ext-ms-win-"));
    suffix.is_some_and(|suffix| !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'))
}

fn library_name(bytes: &[u8]) -> Result<String, &'static str> {
    if bytes.is_empty() || bytes.len() > 255 || !bytes.iter().all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(byte)) { return Err(FAILURE); }
    let name = std::str::from_utf8(bytes).map_err(|_| FAILURE)?.to_ascii_lowercase();
    if !(name.ends_with(".dll") || name.ends_with(".drv")) { return Err(FAILURE); }
    Ok(name)
}

impl Image<'_> {
    fn at(&self, rva: u32, length: usize) -> Result<&[u8], &'static str> {
        let length = u32::try_from(length).map_err(|_| FAILURE)?;
        let end = rva.checked_add(length).ok_or(FAILURE)?;
        let mut matches = self.sections.iter().filter(|section| rva >= section.rva && section.rva.checked_add(section.size).is_some_and(|limit| end <= limit));
        let section = matches.next().ok_or(FAILURE)?;
        if matches.next().is_some() { return Err(FAILURE); }
        slice(self.bytes, section.offset.checked_add(rva - section.rva).ok_or(FAILURE)? as usize, length as usize)
    }

    fn text(&self, rva: u32) -> Result<Vec<u8>, &'static str> {
        let mut output = Vec::new();
        for index in 0..260_u32 {
            let byte = self.at(rva.checked_add(index).ok_or(FAILURE)?, 1)?[0];
            if byte == 0 { return Ok(output); }
            if !byte.is_ascii() { return Err(FAILURE); }
            output.push(byte);
        }
        Err(FAILURE)
    }
}

impl Resources<'_> {
    fn claim(&mut self, relative: u32, length: usize) -> Result<&[u8], &'static str> {
        let start = relative as usize;
        let end = start.checked_add(length).ok_or(FAILURE)?;
        if !relative.is_multiple_of(4) || self.ranges.iter().any(|(left, right)| start < *right && *left < end) { return Err(FAILURE); }
        let bytes = slice(self.bytes, start, length)?;
        self.ranges.push((start, end));
        Ok(bytes)
    }

    fn entries(&mut self, relative: u32, numeric: bool) -> Result<Vec<(u32, u32)>, &'static str> {
        let header = slice(self.bytes, relative as usize, 16)?;
        let named = word(header, 12)? as usize;
        let count = named + word(header, 14)? as usize;
        if count > 512 || count > self.remaining || numeric && (named != 0 || count == 0) { return Err(FAILURE); }
        self.remaining -= count;
        let bytes = self.claim(relative, 16 + count * 8)?;
        let mut entries = Vec::new();
        let mut names = BTreeSet::new();
        let mut previous = None;
        for index in 0..count {
            let name = dword(bytes, 16 + index * 8)?;
            let child = dword(bytes, 20 + index * 8)?;
            if (name & 0x80000000 != 0) != (index < named) || !names.insert(name) { return Err(FAILURE); }
            if index >= named {
                if name > u16::MAX as u32 || previous.is_some_and(|previous| previous >= name) { return Err(FAILURE); }
                previous = Some(name);
            }
            entries.push((name, child));
        }
        for (name, _) in entries.iter().take(named) {
            let offset = (name & 0x7fffffff) as usize;
            let length = word(self.bytes, offset)? as usize;
            if length == 0 || length > 512 { return Err(FAILURE); }
            slice(self.bytes, offset.checked_add(2).ok_or(FAILURE)?, length * 2)?;
        }
        Ok(entries)
    }

    fn manifests(&mut self) -> Result<Vec<EmbeddedManifest>, &'static str> {
        let mut manifests = Vec::new();
        let mut total = 0_usize;
        for (kind, child) in self.entries(0, false)? {
            if kind != 24 { continue; }
            if child & 0x80000000 == 0 { return Err(FAILURE); }
            for (id, child) in self.entries(child & 0x7fffffff, true)? {
                if child & 0x80000000 == 0 { return Err(FAILURE); }
                for (language, child) in self.entries(child & 0x7fffffff, true)? {
                    if child & 0x80000000 != 0 || manifests.len() >= 32 { return Err(FAILURE); }
                    let entry = self.claim(child, 16)?;
                    let rva = dword(entry, 0)?;
                    let size = dword(entry, 4)? as usize;
                    if !(1..=65536).contains(&size) || dword(entry, 8)? != 0 || dword(entry, 12)? != 0 { return Err(FAILURE); }
                    total = total.checked_add(size).ok_or(FAILURE)?;
                    if total > 1024 * 1024 { return Err(FAILURE); }
                    let bytes = self.claim(rva.checked_sub(self.rva).ok_or(FAILURE)?, size)?.to_vec();
                    manifests.push(EmbeddedManifest { id: id as u16, language: language as u16, bytes });
                }
            }
        }
        Ok(manifests)
    }
}

pub fn dependencies(bytes: &[u8]) -> Result<Dependencies, &'static str> {
    if word(bytes, 0)? != 0x5a4d { return Err(FAILURE); }
    let pe = dword(bytes, 60)? as usize;
    if pe < 64 || dword(bytes, pe)? != 0x4550 || word(bytes, pe + 4)? != 0x8664 { return Err(FAILURE); }
    let count = word(bytes, pe + 6)? as usize;
    let length = word(bytes, pe + 20)? as usize;
    let characteristics = word(bytes, pe + 22)?;
    let optional = pe.checked_add(24).ok_or(FAILURE)?;
    slice(bytes, optional, length)?;
    if !(1..=96).contains(&count) || length < 240 || word(bytes, optional)? != 0x20b || characteristics & 2 == 0
        || dword(bytes, optional + 108)? != 16 { return Err(FAILURE); }
    let directory = |index: usize| -> Result<(u32, u32), &'static str> {
        Ok((dword(bytes, optional + 112 + index * 8)?, dword(bytes, optional + 116 + index * 8)?))
    };
    if directory(14)? != (0, 0) { return Err(FAILURE); }
    let mut sections: Vec<Section> = Vec::new();
    for index in 0..count {
        let start = optional + length + index * 40;
        slice(bytes, start, 40)?;
        let virtual_size = dword(bytes, start + 8)?;
        let rva = dword(bytes, start + 12)?;
        let size = dword(bytes, start + 16)?;
        let offset = dword(bytes, start + 20)?;
        slice(bytes, offset as usize, size as usize)?;
        let span = size.max(virtual_size);
        let end = rva.checked_add(span).ok_or(FAILURE)?;
        if sections.iter().any(|section| rva < section.rva + section.extent && section.rva < end) { return Err(FAILURE); }
        sections.push(Section { rva, size: size.min(if virtual_size == 0 { size } else { virtual_size }), extent: span, offset });
    }
    let image = Image { bytes, sections };
    let mut names = BTreeSet::new();
    for (index, stride) in [(1, 20_u32), (13, 32_u32)] {
        let (rva, size) = directory(index)?;
        if rva == 0 && size == 0 { continue; }
        if rva == 0 || size < stride || size > 1024 * 1024 { return Err(FAILURE); }
        let mut terminated = false;
        for offset in (0..=size - stride).step_by(stride as usize) {
            let row = image.at(rva.checked_add(offset).ok_or(FAILURE)?, stride as usize)?;
            if row.iter().all(|byte| *byte == 0) { terminated = true; break; }
            if index == 13 && dword(row, 0)? != 1 { return Err(FAILURE); }
            let name = dword(row, if index == 1 { 12 } else { 4 })?;
            names.insert(library_name(&image.text(name)?)?);
        }
        if !terminated { return Err(FAILURE); }
    }
    let (rva, size) = directory(0)?;
    if rva != 0 || size != 0 {
        if rva == 0 || !(40..=16 * 1024 * 1024).contains(&size) { return Err(FAILURE); }
        let end = rva.checked_add(size).ok_or(FAILURE)?;
        let export = image.at(rva, 40)?;
        let count = dword(export, 20)?;
        if count > 65536 { return Err(FAILURE); }
        let functions = dword(export, 28)?;
        for index in 0..count {
            let function = dword(image.at(functions.checked_add(index * 4).ok_or(FAILURE)?, 4)?, 0)?;
            if !(rva..end).contains(&function) { continue; }
            let forwarder = image.text(function)?;
            if function.checked_add(forwarder.len() as u32 + 1).is_none_or(|limit| limit > end) { return Err(FAILURE); }
            let separator = forwarder.iter().rposition(|byte| *byte == b'.').ok_or(FAILURE)?;
            let target = &forwarder[separator + 1..];
            if target.is_empty() || !target.iter().all(|byte| byte.is_ascii_alphanumeric() || b"_?@$#".contains(byte)) { return Err(FAILURE); }
            let mut library = forwarder[..separator].iter().map(u8::to_ascii_lowercase).collect::<Vec<_>>();
            if !library.ends_with(b".dll") { library.extend_from_slice(b".dll"); }
            names.insert(library_name(&library)?);
        }
    }
    let (rva, size) = directory(2)?;
    let manifests = if rva == 0 && size == 0 { Vec::new() } else {
        if rva == 0 || !(16..=16 * 1024 * 1024).contains(&size) { return Err(FAILURE); }
        Resources { bytes: image.at(rva, size as usize)?, rva, ranges: Vec::new(), remaining: 4096 }.manifests()?
    };
    Ok(Dependencies { dll: characteristics & 0x2000 != 0, names, manifests })
}

#[cfg(test)]
#[path = "install_pe_tests.rs"]
mod tests;
