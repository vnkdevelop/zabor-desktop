import { useId } from 'react';

export interface KeyFigure {
  contour: number;
  wall: number;
  fill: number;
  center: number;
}

export function keyFiguresFromHex(fingerprintHex: string): KeyFigure[] {
  const normalized = fingerprintHex.toLowerCase();
  if (!/^[0-9a-f]{64}$/.test(normalized)) return [];
  const bytes: number[] = [];
  for (let index = 0; index < 32; index += 1) bytes.push(parseInt(normalized.slice(index * 2, index * 2 + 2), 16));
  const readBits = (offset: number, count: number): number => {
    let value = 0;
    for (let step = 0; step < count; step += 1) {
      const bitIndex = offset + step;
      const bit = (bytes[Math.floor(bitIndex / 8)] >> (7 - (bitIndex % 8))) & 1;
      value = (value << 1) | bit;
    }
    return value;
  };
  const figures: KeyFigure[] = [];
  for (let index = 0; index < 3; index += 1) {
    const base = index * 13;
    figures.push({
      contour: readBits(base, 3),
      wall: readBits(base + 3, 3),
      fill: readBits(base + 6, 3),
      center: readBits(base + 9, 4)
    });
  }
  return figures;
}

export function shortKeyCode(fingerprintHex: string): string {
  if (!/^[0-9a-fA-F]{64}$/.test(fingerprintHex)) return '';
  return fingerprintHex.slice(0, 12).toUpperCase();
}

function FigureShape({ figure, index, size }: { figure: KeyFigure; index: number; size: number }) {
  const rawId = useId();
  const clipId = `kf-${rawId.replace(/[^a-zA-Z0-9_-]/g, '')}-${index}`;
  const contours = [
    'M 18 4 A 14 14 0 1 0 18 32 A 14 14 0 1 0 18 4 Z',
    'M 9 5 H 27 Q 31 5 31 9 V 27 Q 31 31 27 31 H 9 Q 5 31 5 27 V 9 Q 5 5 9 5 Z',
    'M 18 3.5 L 32.5 18 L 18 32.5 L 3.5 18 Z',
    'M 18 4.5 L 31.5 29.5 L 4.5 29.5 Z',
    'M 18 4 L 31.3 13.7 L 26.2 29.3 L 9.8 29.3 L 4.7 13.7 Z',
    'M 11 5.9 L 25 5.9 L 32 18 L 25 30.1 L 11 30.1 L 4 18 Z',
    'M 12.2 4 L 23.8 4 L 32 12.2 L 32 23.8 L 23.8 32 L 12.2 32 L 4 23.8 L 4 12.2 Z',
    'M 18 4 L 30 8.5 V 18 C 30 25 24.8 29.8 18 32.5 C 11.2 29.8 6 25 6 18 V 8.5 Z'
  ];
  const contourIndex = figure.contour % 8;
  const contour = contours[contourIndex];
  const cy = contourIndex === 3 ? 21 : 18;
  const filled = figure.fill % 2 === 0;
  const showInnerRing = ((figure.fill >> 1) & 1) === 1;
  const detailColor = filled ? '#161618' : 'currentColor';
  const strokes = detailColor;
  const outerFill = filled ? 'currentColor' : 'none';
  const innerFill = figure.fill >= 4 ? (filled ? 'currentColor' : '#161618') : 'none';
  const wallIndex = figure.wall % 8;
  const wallNode = (() => {
    if (wallIndex === 1) return <path d="M 18 2 V 34" fill="none" stroke={strokes} strokeWidth="1.25" strokeOpacity="0.65" />;
    if (wallIndex === 2) return <path d="M 2 18 H 34" fill="none" stroke={strokes} strokeWidth="1.25" strokeOpacity="0.65" />;
    if (wallIndex === 3) return <path d="M 4 4 L 32 32" fill="none" stroke={strokes} strokeWidth="1.25" strokeOpacity="0.65" />;
    if (wallIndex === 4) return <path d="M 32 4 L 4 32" fill="none" stroke={strokes} strokeWidth="1.25" strokeOpacity="0.65" />;
    if (wallIndex === 5) return <rect x="0" y="0" width="36" height="18" fill={strokes} fillOpacity="0.22" />;
    if (wallIndex === 6) return <rect x="0" y="18" width="36" height="18" fill={strokes} fillOpacity="0.22" />;
    if (wallIndex === 7) return <path d="M 18 2 V 9 M 18 27 V 34 M 2 18 H 9 M 27 18 H 34" fill="none" stroke={strokes} strokeWidth="1.5" strokeLinecap="round" />;
    return null;
  })();
  const centerNode = (() => {
    const sign = figure.center % 16;
    if (sign === 0) return null;
    if (sign === 1) return <circle cx="18" cy={cy} r="2.75" fill="currentColor" />;
    if (sign === 2) return <circle cx="18" cy={cy} r="3" fill="none" stroke="currentColor" strokeWidth="1.5" />;
    if (sign === 3) return <rect x="15" y={cy - 3} width="6" height="6" rx="0.75" fill="currentColor" />;
    if (sign === 4) return <rect x="15" y={cy - 3} width="6" height="6" rx="0.75" fill="none" stroke="currentColor" strokeWidth="1.5" />;
    if (sign === 5) return <path d={`M 18 ${cy - 3.6} L ${18 + 3.6} ${cy} L 18 ${cy + 3.6} L ${18 - 3.6} ${cy} Z`} fill="currentColor" />;
    if (sign === 6) return <path d={`M 18 ${cy - 3.6} L ${18 + 3.6} ${cy} L 18 ${cy + 3.6} L ${18 - 3.6} ${cy} Z`} fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinejoin="round" />;
    if (sign === 7) return <path d={`M 18 ${cy - 3.5} L 22 ${cy + 3} H 14 Z`} fill="currentColor" />;
    if (sign === 8) return <path d={`M 14 ${cy - 3} H 22 L 18 ${cy + 3.5} Z`} fill="currentColor" />;
    if (sign === 9) return <path d={`M 14.5 ${cy} H 21.5 M 18 ${cy - 3.5} V ${cy + 3.5}`} fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" />;
    if (sign === 10) return <path d={`M 15.2 ${cy - 2.8} L 20.8 ${cy + 2.8} M 20.8 ${cy - 2.8} L 15.2 ${cy + 2.8}`} fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" />;
    if (sign === 11) return <path d={`M 14 ${cy} H 22`} fill="none" stroke="currentColor" strokeWidth="1.75" strokeLinecap="round" />;
    if (sign === 12) return <path d={`M 18 ${cy - 4} V ${cy + 4}`} fill="none" stroke="currentColor" strokeWidth="1.75" strokeLinecap="round" />;
    if (sign === 13) return <><circle cx="15" cy={cy} r="1.7" fill="currentColor" /><circle cx="21" cy={cy} r="1.7" fill="currentColor" /></>;
    if (sign === 14) return <><circle cx="18" cy={cy - 3} r="1.7" fill="currentColor" /><circle cx="18" cy={cy + 3} r="1.7" fill="currentColor" /></>;
    return (
      <>
        <circle cx="15.2" cy={cy - 2.8} r="1.35" fill="currentColor" />
        <circle cx="20.8" cy={cy - 2.8} r="1.35" fill="currentColor" />
        <circle cx="15.2" cy={cy + 2.8} r="1.35" fill="currentColor" />
        <circle cx="20.8" cy={cy + 2.8} r="1.35" fill="currentColor" />
      </>
    );
  })();
  return (
    <svg viewBox="0 0 36 36" width={size} height={size} className="shrink-0 text-textMain" aria-hidden="true" data-key-figure={index}>
      <defs>
        <clipPath id={clipId}>
          <path d={contour} />
        </clipPath>
      </defs>
      <path d={contour} fill={outerFill} />
      <g clipPath={`url(#${clipId})`}>
        {wallNode}
        {(showInnerRing || figure.fill >= 4) && (
          <path
            d={contour}
            fill={innerFill}
            stroke={strokes}
            strokeWidth="1.15"
            strokeLinejoin="round"
            transform={`translate(18 ${cy}) scale(0.58) translate(-18 ${-cy})`}
          />
        )}
        <g style={{ color: detailColor }}>{centerNode}</g>
      </g>
      <path d={contour} fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinejoin="round" strokeLinecap="round" />
    </svg>
  );
}

export function KeyFigures({ fingerprintHex, className = '', size = 52 }: { fingerprintHex: string; className?: string; size?: number }) {
  const figures = keyFiguresFromHex(fingerprintHex);
  if (figures.length !== 3) return null;
  const gapClass = size >= 48 ? 'gap-3' : 'gap-1.5';
  return (
    <div className={`flex items-center ${gapClass} shrink-0 ${className}`} data-key-figures={fingerprintHex.slice(0, 12).toLowerCase()}>
      {figures.map((figure, index) => <FigureShape key={index} figure={figure} index={index} size={size} />)}
    </div>
  );
}
