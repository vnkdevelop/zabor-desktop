import crypto from 'node:crypto';

export function inspectPe(bytes) {
  function need(offset, length) {
    if (!Number.isSafeInteger(offset) || offset < 0 || offset + length > bytes.length) throw new Error('private-pe-out-of-bounds');
  }
  need(0, 64);
  if (bytes.readUInt16LE(0) !== 0x5a4d) throw new Error('private-pe-mz-required');
  const pe = bytes.readUInt32LE(60);
  need(pe, 24);
  if (bytes.readUInt32LE(pe) !== 0x4550 || bytes.readUInt16LE(pe + 4) !== 0x8664) throw new Error('private-pe-x64-required');
  const sectionCount = bytes.readUInt16LE(pe + 6);
  const optionalLength = bytes.readUInt16LE(pe + 20);
  const characteristics = bytes.readUInt16LE(pe + 22);
  const optional = pe + 24;
  need(optional, optionalLength);
  if (optionalLength < 240 || bytes.readUInt16LE(optional) !== 0x20b || !(characteristics & 2) || sectionCount < 1 || sectionCount > 96) throw new Error('private-pe32plus-required');
  const count = bytes.readUInt32LE(optional + 108);
  if (count !== 16) throw new Error('private-pe-directories-required');
  const sections = [];
  for (let index = 0; index < sectionCount; index++) {
    const offset = optional + optionalLength + index * 40;
    need(offset, 40);
    const section = { virtualSize: bytes.readUInt32LE(offset + 8), rva: bytes.readUInt32LE(offset + 12), size: bytes.readUInt32LE(offset + 16), offset: bytes.readUInt32LE(offset + 20) };
    need(section.offset, section.size);
    const end = section.rva + Math.max(section.size, section.virtualSize);
    if (end > 0xffffffff || sections.some(value => section.rva < value.rva + Math.max(value.size, value.virtualSize) && value.rva < end)) throw new Error('private-pe-ambiguous-section');
    sections.push(section);
  }
  function at(rva, length = 1) {
    const section = sections.find(value => rva >= value.rva && rva + length <= value.rva + Math.min(value.size, value.virtualSize || value.size));
    if (!section) throw new Error('private-pe-unmapped-rva');
    const offset = section.offset + rva - section.rva;
    need(offset, length);
    return offset;
  }
  function text(rva) {
    const start = at(rva);
    let end = start;
    while (end < bytes.length && end - start < 260 && bytes[end] !== 0) end++;
    if (end === bytes.length || end - start === 260) throw new Error('private-pe-invalid-import-name');
    at(rva, end - start + 1);
    if (bytes.subarray(start, end).some(value => value > 127)) throw new Error('private-pe-invalid-import-name');
    const name = bytes.toString('ascii', start, end).toLowerCase();
    if (!/^[a-z0-9_.-]+\.(dll|drv)$/.test(name)) throw new Error('private-pe-invalid-import-name');
    return name;
  }
  const directory = index => ({ rva: bytes.readUInt32LE(optional + 112 + index * 8), size: bytes.readUInt32LE(optional + 116 + index * 8) });
  const imports = new Set();
  for (const [index, stride] of [[1, 20], [13, 32]]) {
    const entry = directory(index);
    if (!entry.rva && !entry.size) continue;
    if (!entry.rva || entry.size < stride) throw new Error('private-pe-import-directory-invalid');
    let terminated = false;
    for (let offset = 0; offset + stride <= entry.size; offset += stride) {
      const start = at(entry.rva + offset, stride);
      const row = bytes.subarray(start, start + stride);
      if (row.every(value => value === 0)) { terminated = true; break; }
      if (index === 13 && bytes.readUInt32LE(start) !== 1) throw new Error('private-pe-delay-va-unsupported');
      imports.add(text(bytes.readUInt32LE(start + (index === 1 ? 12 : 4))));
    }
    if (!terminated) throw new Error('private-pe-import-directory-unterminated');
  }
  const exports = directory(0);
  if (exports.rva || exports.size) {
    if (!exports.rva || exports.size < 40 || exports.size > 16777216) throw new Error('private-pe-export-directory-invalid');
    const start = at(exports.rva, 40);
    const count = bytes.readUInt32LE(start + 20);
    const functions = bytes.readUInt32LE(start + 28);
    if (count > 65536) throw new Error('private-pe-export-directory-invalid');
    for (let index = 0; index < count; index++) {
      const rva = bytes.readUInt32LE(at(functions + index * 4, 4));
      if (rva < exports.rva || rva >= exports.rva + exports.size) continue;
      const position = at(rva);
      let end = position;
      while (end < bytes.length && end - position < 260 && bytes[end] !== 0) end++;
      if (end === bytes.length || end - position === 260 || rva + end - position + 1 > exports.rva + exports.size) throw new Error('private-pe-export-forwarder-invalid');
      at(rva, end - position + 1);
      const forwarder = bytes.subarray(position, end);
      if (forwarder.some(value => value > 127)) throw new Error('private-pe-export-forwarder-invalid');
      const value = forwarder.toString('ascii');
      const separator = value.lastIndexOf('.');
      let library = value.slice(0, separator).toLowerCase();
      if (separator < 1 || !/^[a-zA-Z0-9_?@$#]+$/.test(value.slice(separator + 1))) throw new Error('private-pe-export-forwarder-invalid');
      if (!library.endsWith('.dll')) library += '.dll';
      if (!/^[a-z0-9_.-]+\.dll$/.test(library)) throw new Error('private-pe-export-forwarder-invalid');
      imports.add(library);
    }
  }
  const clr = directory(14);
  if (clr.rva || clr.size) throw new Error('private-pe-managed-payload-rejected');
  const certificate = directory(4);
  if (Boolean(certificate.rva) !== Boolean(certificate.size)) throw new Error('private-pe-certificate-invalid');
  if (certificate.size) need(certificate.rva, certificate.size);
  let version = null;
  const manifests = [];
  const resources = directory(2);
  if (resources.rva || resources.size) {
    if (!resources.rva || resources.size < 16 || resources.size > 16777216) throw new Error('private-pe-resource-directory-invalid');
    at(resources.rva, resources.size);
    const ranges = [];
    let remaining = 4096;
    let manifestBytes = 0;
    function resourceOffset(relative, length) {
      if (!Number.isSafeInteger(relative) || relative < 0 || relative + length > resources.size) throw new Error('private-pe-resource-directory-invalid');
      return at(resources.rva + relative, length);
    }
    function claimResource(relative, length) {
      if (relative % 4 || ranges.some(([start, end]) => relative < end && start < relative + length)) throw new Error('private-pe-resource-directory-invalid');
      const offset = resourceOffset(relative, length);
      ranges.push([relative, relative + length]);
      return offset;
    }
    function versionBlock(data, offset, limit, depth = 0) {
      if (depth > 4) throw new Error('private-pe-version-invalid');
      if (offset + 6 > limit) throw new Error('private-pe-version-invalid');
      const length = data.readUInt16LE(offset);
      const valueLength = data.readUInt16LE(offset + 2);
      const type = data.readUInt16LE(offset + 4);
      const end = offset + length;
      if (length < 8 || end > limit || type > 1) throw new Error('private-pe-version-invalid');
      let position = offset + 6;
      const keyStart = position;
      while (position + 2 <= end && data.readUInt16LE(position) !== 0) position += 2;
      if (position + 2 > end || position - keyStart > 512) throw new Error('private-pe-version-invalid');
      const key = data.toString('utf16le', keyStart, position);
      position = (position + 2 + 3) & ~3;
      const valueSize = valueLength * (type === 1 ? 2 : 1);
      if (position + valueSize > end) throw new Error('private-pe-version-invalid');
      const value = data.subarray(position, position + valueSize);
      position = (position + valueSize + 3) & ~3;
      const children = [];
      while (position + 6 <= end) {
        if (children.length > 512) throw new Error('private-pe-version-invalid');
        const child = versionBlock(data, position, end, depth + 1);
        children.push(child);
        position = (child.end + 3) & ~3;
      }
      return { key, value, children, end };
    }
    function parseVersion(rva, size) {
      if (size < 92 || size > 65536) throw new Error('private-pe-version-invalid');
      const start = at(rva, size);
      const data = bytes.subarray(start, start + size);
      const root = versionBlock(data, 0, size);
      if (root.key !== 'VS_VERSION_INFO' || root.value.length !== 52 || root.value.readUInt32LE(0) !== 0xfeef04bd) throw new Error('private-pe-version-invalid');
      const flags = root.value.readUInt32LE(28) & root.value.readUInt32LE(24);
      if (flags & 1) throw new Error('private-pe-debug-version-rejected');
      const strings = Object.create(null);
      for (const group of root.children.filter(value => value.key === 'StringFileInfo')) {
        for (const table of group.children) {
          for (const field of table.children) {
            const value = field.value.toString('utf16le').replace(/\0+$/, '');
            if (value.includes('\0') || (strings[field.key] !== undefined && strings[field.key] !== value)) throw new Error('private-pe-version-language-mismatch');
            strings[field.key] = value;
          }
        }
      }
      const result = { flags, fileType: root.value.readUInt32LE(36), strings };
      if (version && JSON.stringify(version) !== JSON.stringify(result)) throw new Error('private-pe-version-language-mismatch');
      version = result;
    }
    function walkResource(relative, level, kind, id = null) {
      const offset = resourceOffset(relative, 16);
      const named = bytes.readUInt16LE(offset + 12);
      const count = named + bytes.readUInt16LE(offset + 14);
      if (count > 512 || count > remaining || level > 2 || kind === 24 && (named || !count)) throw new Error('private-pe-resource-directory-invalid');
      remaining -= count;
      claimResource(relative, 16 + count * 8);
      const names = new Set();
      let previous = -1;
      for (let index = 0; index < count; index++) {
        const row = resourceOffset(relative + 16 + index * 8, 8);
        const name = bytes.readUInt32LE(row);
        const child = bytes.readUInt32LE(row + 4);
        if (Boolean(name & 0x80000000) !== (index < named) || names.has(name)) throw new Error('private-pe-resource-directory-invalid');
        names.add(name);
        if (index < named) {
          const start = name & 0x7fffffff;
          const length = bytes.readUInt16LE(resourceOffset(start, 2));
          if (!length || length > 512) throw new Error('private-pe-resource-directory-invalid');
          resourceOffset(start + 2, length * 2);
        } else {
          if (name > 65535 || name <= previous) throw new Error('private-pe-resource-directory-invalid');
          previous = name;
        }
        const selected = level === 0 ? (name === 16 || name === 24 ? name : null) : kind;
        if (selected === null) continue;
        if (child & 0x80000000) walkResource(child & 0x7fffffff, level + 1, selected, level === 1 ? name : id);
        else {
          if (level !== 2) throw new Error('private-pe-resource-directory-invalid');
          const entry = claimResource(child, 16);
          const rva = bytes.readUInt32LE(entry);
          const size = bytes.readUInt32LE(entry + 4);
          if (bytes.readUInt32LE(entry + 12) !== 0) throw new Error('private-pe-resource-directory-invalid');
          const start = claimResource(rva - resources.rva, size);
          if (selected === 16) parseVersion(rva, size);
          else {
            if (!size || size > 65536 || bytes.readUInt32LE(entry + 8) !== 0 || manifests.length >= 32) throw new Error('private-pe-manifest-invalid');
            manifestBytes += size;
            if (manifestBytes > 1048576) throw new Error('private-pe-manifest-invalid');
            manifests.push({ id, language: name, size, sha256: crypto.createHash('sha256').update(bytes.subarray(start, start + size)).digest('hex') });
          }
        }
      }
    }
    walkResource(0, 0, null);
  }
  const debug = directory(6);
  if (debug.rva || debug.size) {
    if (!debug.rva || debug.size % 28) throw new Error('private-pe-debug-directory-invalid');
    for (let offset = 0; offset < debug.size; offset += 28) {
      const row = at(debug.rva + offset, 28);
      const size = bytes.readUInt32LE(row + 16);
      const position = bytes.readUInt32LE(row + 24);
      need(position, size);
      if (bytes.readUInt32LE(row + 12) === 2 && size >= 24 && bytes.toString('ascii', position, position + 4) === 'RSDS') {
        const pdb = bytes.toString('utf8', position + 24, position + size).replace(/\0.*$/s, '');
        if (/(^|[\\/])debug([\\/]|$)|prototype|oldmain|olddebug/i.test(pdb)) throw new Error('private-pe-debug-prototype-provenance-rejected');
      }
    }
  }
  return { architecture: 'x64', subsystem: bytes.readUInt16LE(optional + 68), dll: Boolean(characteristics & 0x2000), signed: certificate.size !== 0, imports: [...imports].sort(), version, manifests };
}
