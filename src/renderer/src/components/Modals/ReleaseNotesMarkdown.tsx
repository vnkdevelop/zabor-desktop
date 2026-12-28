import React, { useMemo } from 'react';

interface ReleaseNotesMarkdownProps {
  content: string;
  onOpenUrl?: (url: string) => void;
}

const ESCAPABLE = new Set(['\\', '*', '_', '`', '[', ']', '~']);

function sanitizeUrl(raw: string): string | null {
  try {
    const parsed = new URL(raw.trim());
    if (parsed.protocol === 'https:' || parsed.protocol === 'http:') {
      return parsed.href;
    }
    return null;
  } catch {
    return null;
  }
}

function isWordChar(ch: string | undefined): boolean {
  if (!ch) return false;
  return /[\p{L}\p{N}_]/u.test(ch);
}

function findClosingDelimiter(text: string, start: number, marker: string, requireBoundary: boolean): number {
  let index = start;
  while (index <= text.length - marker.length) {
    if (text[index] === '\\') {
      index += 2;
      continue;
    }
    if (text.startsWith(marker, index)) {
      const prev = text[index - 1];
      const next = text[index + marker.length];
      if (!requireBoundary || !isWordChar(next)) {
        if (prev && prev !== ' ' && prev !== '\t') {
          return index;
        }
      }
    }
    index += 1;
  }
  return -1;
}

function findClosingBracket(text: string, start: number): number {
  let depth = 1;
  let index = start;
  while (index < text.length) {
    if (text[index] === '\\') {
      index += 2;
      continue;
    }
    if (text[index] === '[') depth += 1;
    else if (text[index] === ']') {
      depth -= 1;
      if (depth === 0) return index;
    }
    index += 1;
  }
  return -1;
}

function findClosingParen(text: string, start: number): number {
  let depth = 1;
  let index = start;
  while (index < text.length) {
    if (text[index] === '\\') {
      index += 2;
      continue;
    }
    if (text[index] === '(') depth += 1;
    else if (text[index] === ')') {
      depth -= 1;
      if (depth === 0) return index;
    }
    index += 1;
  }
  return -1;
}

function renderLink(
  label: React.ReactNode,
  rawUrl: string,
  key: string,
  onOpenUrl?: (url: string) => void,
): React.ReactNode {
  const safeUrl = sanitizeUrl(rawUrl);
  if (!safeUrl) {
    return <React.Fragment key={key}>{label}</React.Fragment>;
  }
  return (
    <a
      key={key}
      href={safeUrl}
      onClick={(event) => {
        event.preventDefault();
        onOpenUrl?.(safeUrl);
      }}
      className="text-primaryText hover:underline break-all cursor-pointer"
      rel="noreferrer noopener"
    >
      {label}
    </a>
  );
}

function renderInline(
  text: string,
  keyPrefix: string,
  onOpenUrl?: (url: string) => void,
  depth = 0,
): React.ReactNode[] {
  if (depth > 6) return [text];
  const nodes: React.ReactNode[] = [];
  let buffer = '';
  let index = 0;
  let tokenId = 0;

  const flush = () => {
    if (buffer.length > 0) {
      nodes.push(buffer);
      buffer = '';
    }
  };

  while (index < text.length) {
    const ch = text[index];

    if (ch === '\\' && index + 1 < text.length && ESCAPABLE.has(text[index + 1])) {
      buffer += text[index + 1];
      index += 2;
      continue;
    }

    if (ch === '`') {
      const end = text.indexOf('`', index + 1);
      if (end > index + 1) {
        flush();
        tokenId += 1;
        nodes.push(
          <code
            key={`${keyPrefix}-c-${tokenId}`}
            className="px-1.5 py-0.5 rounded bg-white/[0.08] border border-white/[0.08] font-mono text-[12px] text-white/95"
          >
            {text.slice(index + 1, end)}
          </code>,
        );
        index = end + 1;
        continue;
      }
    }

    if (ch === '[') {
      const labelEnd = findClosingBracket(text, index + 1);
      if (labelEnd !== -1 && text[labelEnd + 1] === '(') {
        const urlEnd = findClosingParen(text, labelEnd + 2);
        if (urlEnd !== -1) {
          const labelText = text.slice(index + 1, labelEnd);
          const rawUrl = text.slice(labelEnd + 2, urlEnd).trim();
          const safeUrl = sanitizeUrl(rawUrl);
          if (safeUrl) {
            flush();
            tokenId += 1;
            const k = `${keyPrefix}-a-${tokenId}`;
            nodes.push(
              renderLink(
                renderInline(labelText, k, onOpenUrl, depth + 1),
                safeUrl,
                k,
                onOpenUrl,
              ),
            );
            index = urlEnd + 1;
            continue;
          }
          flush();
          tokenId += 1;
          nodes.push(
            <React.Fragment key={`${keyPrefix}-u-${tokenId}`}>
              {renderInline(labelText, `${keyPrefix}-ut-${tokenId}`, onOpenUrl, depth + 1)}
            </React.Fragment>,
          );
          index = urlEnd + 1;
          continue;
        }
      }
    }

    if (
      (text.startsWith('https://', index) || text.startsWith('http://', index)) &&
      !isWordChar(text[index - 1])
    ) {
      let end = index;
      while (end < text.length && !/\s/.test(text[end]) && text[end] !== '<' && text[end] !== '>') {
        end += 1;
      }
      let candidate = text.slice(index, end);
      let trailing = '';
      while (candidate.length > 0 && /[.,;:!?'"\]]$/.test(candidate)) {
        trailing = candidate[candidate.length - 1] + trailing;
        candidate = candidate.slice(0, -1);
      }
      while (candidate.endsWith(')')) {
        const opens = (candidate.match(/\(/g) ?? []).length;
        const closes = (candidate.match(/\)/g) ?? []).length;
        if (closes > opens) {
          trailing = ')' + trailing;
          candidate = candidate.slice(0, -1);
        } else {
          break;
        }
      }
      const safeUrl = sanitizeUrl(candidate);
      if (safeUrl) {
        flush();
        tokenId += 1;
        nodes.push(renderLink(candidate, safeUrl, `${keyPrefix}-url-${tokenId}`, onOpenUrl));
        buffer += trailing;
        index = end;
        continue;
      }
    }

    if (text.startsWith('***', index) && text[index + 3] && !/\s/.test(text[index + 3])) {
      const end = findClosingDelimiter(text, index + 3, '***', false);
      if (end !== -1) {
        flush();
        tokenId += 1;
        const k = `${keyPrefix}-bi-${tokenId}`;
        nodes.push(
          <strong key={k} className="font-bold text-white">
            <em>{renderInline(text.slice(index + 3, end), k, onOpenUrl, depth + 1)}</em>
          </strong>,
        );
        index = end + 3;
        continue;
      }
    }

    if (text.startsWith('**', index) && text[index + 2] && !/\s/.test(text[index + 2])) {
      const end = findClosingDelimiter(text, index + 2, '**', false);
      if (end !== -1) {
        flush();
        tokenId += 1;
        const k = `${keyPrefix}-b-${tokenId}`;
        nodes.push(
          <strong key={k} className="font-bold text-white">
            {renderInline(text.slice(index + 2, end), k, onOpenUrl, depth + 1)}
          </strong>,
        );
        index = end + 2;
        continue;
      }
    }

    if (
      text.startsWith('__', index) &&
      !isWordChar(text[index - 1]) &&
      text[index + 2] &&
      !/\s/.test(text[index + 2])
    ) {
      const end = findClosingDelimiter(text, index + 2, '__', true);
      if (end !== -1) {
        flush();
        tokenId += 1;
        const k = `${keyPrefix}-bu-${tokenId}`;
        nodes.push(
          <strong key={k} className="font-bold text-white">
            {renderInline(text.slice(index + 2, end), k, onOpenUrl, depth + 1)}
          </strong>,
        );
        index = end + 2;
        continue;
      }
    }

    if (text.startsWith('~~', index) && text[index + 2] && !/\s/.test(text[index + 2])) {
      const end = findClosingDelimiter(text, index + 2, '~~', false);
      if (end !== -1) {
        flush();
        tokenId += 1;
        const k = `${keyPrefix}-s-${tokenId}`;
        nodes.push(
          <del key={k} className="text-textMuted line-through">
            {renderInline(text.slice(index + 2, end), k, onOpenUrl, depth + 1)}
          </del>,
        );
        index = end + 2;
        continue;
      }
    }

    if (ch === '*' && text[index + 1] && !/\s/.test(text[index + 1])) {
      const end = findClosingDelimiter(text, index + 1, '*', false);
      if (end !== -1) {
        flush();
        tokenId += 1;
        const k = `${keyPrefix}-i-${tokenId}`;
        nodes.push(
          <em key={k} className="italic text-white/95">
            {renderInline(text.slice(index + 1, end), k, onOpenUrl, depth + 1)}
          </em>,
        );
        index = end + 1;
        continue;
      }
    }

    if (
      ch === '_' &&
      !isWordChar(text[index - 1]) &&
      text[index + 1] &&
      !/\s/.test(text[index + 1])
    ) {
      const end = findClosingDelimiter(text, index + 1, '_', true);
      if (end !== -1) {
        flush();
        tokenId += 1;
        const k = `${keyPrefix}-iu-${tokenId}`;
        nodes.push(
          <em key={k} className="italic text-white/95">
            {renderInline(text.slice(index + 1, end), k, onOpenUrl, depth + 1)}
          </em>,
        );
        index = end + 1;
        continue;
      }
    }

    buffer += ch;
    index += 1;
  }

  flush();
  return nodes;
}

const HEADING_RE = /^(#{1,4})\s+(.+?)\s*#*$/;
const HR_RE = /^(?:-\s*){3,}$|^(?:\*\s*){3,}$|^(?:_\s*){3,}$/;
const FENCE_RE = /^(`{3,}|~{3,})/;
const UNORDERED_RE = /^(?:[-*+—])\s+(.*)$/;
const TASK_RE = /^\[([ xX])\]\s+(.*)$/;
const ORDERED_RE = /^\d+\.\s+(.*)$/;
const BLOCKQUOTE_RE = /^>\s?(.*)$/;

function isBlockStart(line: string): boolean {
  const trimmed = line.trim();
  return (
    FENCE_RE.test(trimmed) ||
    HEADING_RE.test(trimmed) ||
    HR_RE.test(trimmed) ||
    BLOCKQUOTE_RE.test(trimmed) ||
    UNORDERED_RE.test(trimmed) ||
    ORDERED_RE.test(trimmed)
  );
}

function renderBlocks(
  lines: string[],
  keyPrefix: string,
  onOpenUrl?: (url: string) => void,
): React.ReactNode[] {
  const blocks: React.ReactNode[] = [];
  let index = 0;
  let blockId = 0;

  while (index < lines.length) {
    const rawLine = lines[index];
    const trimmed = rawLine.trim();

    if (trimmed.length === 0) {
      index += 1;
      continue;
    }

    const fenceMatch = FENCE_RE.exec(trimmed);
    if (fenceMatch) {
      const marker = fenceMatch[1];
      const codeLines: string[] = [];
      index += 1;
      while (index < lines.length && !lines[index].trim().startsWith(marker)) {
        codeLines.push(lines[index]);
        index += 1;
      }
      if (index < lines.length) index += 1;
      blockId += 1;
      blocks.push(
        <pre
          key={`${keyPrefix}-pre-${blockId}`}
          className="bg-black/40 border border-white/[0.08] rounded-lg px-3 py-2 overflow-x-auto text-xs font-mono text-white/90"
        >
          <code>{codeLines.join('\n')}</code>
        </pre>,
      );
      continue;
    }

    if (HR_RE.test(trimmed)) {
      blockId += 1;
      blocks.push(
        <hr key={`${keyPrefix}-hr-${blockId}`} className="border-t border-white/[0.08] my-2" />,
      );
      index += 1;
      continue;
    }

    const headingMatch = HEADING_RE.exec(trimmed);
    if (headingMatch) {
      const level = headingMatch[1].length;
      const content = headingMatch[2];
      blockId += 1;
      const k = `${keyPrefix}-h-${blockId}`;
      const children = renderInline(content, k, onOpenUrl);
      if (level === 1) {
        blocks.push(
          <h1 key={k} className="text-base font-bold text-white pb-1 border-b border-white/[0.08]">
            {children}
          </h1>,
        );
      } else if (level === 2) {
        blocks.push(
          <h2 key={k} className="text-sm font-bold text-white pb-1 border-b border-white/[0.08]">
            {children}
          </h2>,
        );
      } else if (level === 3) {
        blocks.push(
          <h3 key={k} className="text-xs font-bold text-white/95">
            {children}
          </h3>,
        );
      } else {
        blocks.push(
          <h4 key={k} className="text-xs font-bold text-white/90">
            {children}
          </h4>,
        );
      }
      index += 1;
      continue;
    }

    if (BLOCKQUOTE_RE.test(trimmed)) {
      const quoteLines: string[] = [];
      while (index < lines.length) {
        const match = BLOCKQUOTE_RE.exec(lines[index].trim());
        if (!match) break;
        quoteLines.push(match[1]);
        index += 1;
      }
      blockId += 1;
      const k = `${keyPrefix}-bq-${blockId}`;
      blocks.push(
        <blockquote
          key={k}
          className="border-l-2 border-primary/60 pl-3 text-textMuted space-y-1"
        >
          {renderBlocks(quoteLines, k, onOpenUrl)}
        </blockquote>,
      );
      continue;
    }

    if (UNORDERED_RE.test(trimmed)) {
      const items: { text: string; checked: boolean | null }[] = [];
      while (index < lines.length) {
        const match = UNORDERED_RE.exec(lines[index].trim());
        if (!match) break;
        const taskMatch = TASK_RE.exec(match[1]);
        if (taskMatch) {
          items.push({
            text: taskMatch[2],
            checked: taskMatch[1].toLowerCase() === 'x',
          });
        } else {
          items.push({ text: match[1], checked: null });
        }
        index += 1;
      }
      blockId += 1;
      const listKey = `${keyPrefix}-ul-${blockId}`;
      blocks.push(
        <ul key={listKey} className="space-y-1.5">
          {items.map((item, itemIdx) => {
            const itemKey = `${listKey}-${itemIdx}`;
            return (
              <li key={itemKey} className="flex items-start gap-2">
                {item.checked === null ? (
                  <span className="text-primaryText select-none mt-[1px] shrink-0">•</span>
                ) : (
                  <span
                    className={`mt-[4px] w-3.5 h-3.5 rounded-[4px] border shrink-0 flex items-center justify-center text-[10px] leading-none select-none ${
                      item.checked
                        ? 'bg-primary/25 border-primary/70 text-primaryText'
                        : 'bg-white/[0.04] border-white/[0.18] text-transparent'
                    }`}
                  >
                    {item.checked ? '✓' : '·'}
                  </span>
                )}
                <span className="flex-1 min-w-0 break-words">
                  {renderInline(item.text, itemKey, onOpenUrl)}
                </span>
              </li>
            );
          })}
        </ul>,
      );
      continue;
    }

    if (ORDERED_RE.test(trimmed)) {
      const items: string[] = [];
      while (index < lines.length) {
        const match = ORDERED_RE.exec(lines[index].trim());
        if (!match) break;
        items.push(match[1]);
        index += 1;
      }
      blockId += 1;
      const listKey = `${keyPrefix}-ol-${blockId}`;
      blocks.push(
        <ol
          key={listKey}
          className="space-y-1.5 list-decimal list-inside marker:text-primaryText marker:font-semibold"
        >
          {items.map((item, itemIdx) => {
            const itemKey = `${listKey}-${itemIdx}`;
            return (
              <li key={itemKey} className="break-words">
                {renderInline(item, itemKey, onOpenUrl)}
              </li>
            );
          })}
        </ol>,
      );
      continue;
    }

    const paragraphLines: string[] = [];
    while (index < lines.length && lines[index].trim().length > 0 && !isBlockStart(lines[index])) {
      paragraphLines.push(lines[index].trim());
      index += 1;
    }
    if (paragraphLines.length === 0) {
      paragraphLines.push(trimmed);
      index += 1;
    }
    blockId += 1;
    const pKey = `${keyPrefix}-p-${blockId}`;
    blocks.push(
      <p key={pKey} className="text-sm text-white/90 leading-relaxed break-words">
        {paragraphLines.map((line, lineIdx) => (
          <React.Fragment key={`${pKey}-${lineIdx}`}>
            {lineIdx > 0 && <br />}
            {renderInline(line, `${pKey}-${lineIdx}`, onOpenUrl)}
          </React.Fragment>
        ))}
      </p>,
    );
  }

  return blocks;
}

export const ReleaseNotesMarkdown: React.FC<ReleaseNotesMarkdownProps> = ({
  content,
  onOpenUrl,
}) => {
  const rendered = useMemo(() => {
    const normalized = content.replace(/\r\n/g, '\n').replace(/\r/g, '\n');
    return renderBlocks(normalized.split('\n'), 'rn', onOpenUrl);
  }, [content, onOpenUrl]);

  return <div className="space-y-2.5 text-sm text-white/90 leading-relaxed">{rendered}</div>;
};
