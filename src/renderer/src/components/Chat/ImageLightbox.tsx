import { useCallback, useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { ArrowSquareOut, Broom, DotsThree, DownloadSimple, Minus, Plus, X } from '@phosphor-icons/react';
import { useTranslation } from 'react-i18next';

interface ImageLightboxProps {
  src: string;
  name: string;
  sizeLabel: string;
  savedPath: string | null;
  hasStoredName: boolean;
  onClose: () => void;
  onDownload: () => void;
  onClearFile: () => void;
}

const MIN_SCALE = 1;
const MAX_SCALE = 6;
const ZOOM_STEP = 1.18;
const DOUBLE_CLICK_SCALE = 2.5;

export function ImageLightbox({
  src,
  name,
  sizeLabel,
  savedPath,
  hasStoredName,
  onClose,
  onDownload,
  onClearFile
}: ImageLightboxProps) {
  const { t } = useTranslation();
  const stageRef = useRef<HTMLDivElement>(null);
  const imageRef = useRef<HTMLImageElement>(null);
  const [scale, setScale] = useState(1);
  const [offset, setOffset] = useState({ x: 0, y: 0 });
  const [dragging, setDragging] = useState(false);
  const [menuOpen, setMenuOpen] = useState(false);
  const scaleRef = useRef(scale);
  const offsetRef = useRef(offset);
  scaleRef.current = scale;
  offsetRef.current = offset;
  const dragStartRef = useRef<{ x: number; y: number; originX: number; originY: number; pointerId: number } | null>(null);
  const movedRef = useRef(false);

  const clampOffset = useCallback((nextScale: number, x: number, y: number) => {
    if (nextScale <= MIN_SCALE + 0.01) return { x: 0, y: 0 };
    const stage = stageRef.current;
    const img = imageRef.current;
    if (!stage || !img) return { x: 0, y: 0 };
    const stageWidth = stage.clientWidth;
    const stageHeight = stage.clientHeight;
    const baseWidth = img.offsetWidth;
    const baseHeight = img.offsetHeight;
    const maxX = Math.max(0, (baseWidth * nextScale - stageWidth) / 2);
    const maxY = Math.max(0, (baseHeight * nextScale - stageHeight) / 2);
    return {
      x: Math.max(-maxX, Math.min(maxX, x)),
      y: Math.max(-maxY, Math.min(maxY, y))
    };
  }, []);

  const applyZoom = useCallback((targetScale: number, clientX?: number, clientY?: number) => {
    const prevScale = scaleRef.current;
    const prevOffset = offsetRef.current;
    const clamped = Math.max(MIN_SCALE, Math.min(MAX_SCALE, targetScale));
    const nextScale = clamped < 1.03 ? MIN_SCALE : clamped;
    if (nextScale === MIN_SCALE) {
      setScale(MIN_SCALE);
      setOffset({ x: 0, y: 0 });
      return;
    }
    const stage = stageRef.current;
    let nextX = prevOffset.x * (nextScale / prevScale);
    let nextY = prevOffset.y * (nextScale / prevScale);
    if (stage && clientX !== undefined && clientY !== undefined) {
      const rect = stage.getBoundingClientRect();
      const cx = clientX - (rect.left + rect.width / 2);
      const cy = clientY - (rect.top + rect.height / 2);
      const ratio = nextScale / prevScale;
      nextX = cx - (cx - prevOffset.x) * ratio;
      nextY = cy - (cy - prevOffset.y) * ratio;
    }
    setScale(nextScale);
    setOffset(clampOffset(nextScale, nextX, nextY));
  }, [clampOffset]);

  const resetZoom = useCallback(() => {
    setScale(MIN_SCALE);
    setOffset({ x: 0, y: 0 });
  }, []);

  useEffect(() => {
    const stage = stageRef.current;
    if (!stage) return;
    const handleWheel = (event: WheelEvent) => {
      event.preventDefault();
      event.stopPropagation();
      const factor = event.deltaY < 0 ? ZOOM_STEP : 1 / ZOOM_STEP;
      applyZoom(scaleRef.current * factor, event.clientX, event.clientY);
    };
    stage.addEventListener('wheel', handleWheel, { passive: false });
    return () => stage.removeEventListener('wheel', handleWheel);
  }, [applyZoom]);

  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        onClose();
      } else if (event.key === '+' || event.key === '=') {
        event.preventDefault();
        applyZoom(scaleRef.current * ZOOM_STEP);
      } else if (event.key === '-') {
        event.preventDefault();
        applyZoom(scaleRef.current / ZOOM_STEP);
      } else if (event.key === '0') {
        event.preventDefault();
        resetZoom();
      }
    };
    window.addEventListener('keydown', handleKeyDown);
    return () => window.removeEventListener('keydown', handleKeyDown);
  }, [applyZoom, onClose, resetZoom]);

  const handlePointerDown = (event: React.PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) return;
    setMenuOpen(false);
    movedRef.current = false;
    if (scaleRef.current <= MIN_SCALE + 0.01) return;
    event.preventDefault();
    event.currentTarget.setPointerCapture(event.pointerId);
    dragStartRef.current = {
      x: event.clientX,
      y: event.clientY,
      originX: offsetRef.current.x,
      originY: offsetRef.current.y,
      pointerId: event.pointerId
    };
    setDragging(true);
  };

  const handlePointerMove = (event: React.PointerEvent<HTMLDivElement>) => {
    const start = dragStartRef.current;
    if (!start || start.pointerId !== event.pointerId) return;
    const dx = event.clientX - start.x;
    const dy = event.clientY - start.y;
    if (Math.abs(dx) > 3 || Math.abs(dy) > 3) movedRef.current = true;
    setOffset(clampOffset(scaleRef.current, start.originX + dx, start.originY + dy));
  };

  const handlePointerEnd = (event: React.PointerEvent<HTMLDivElement>) => {
    const start = dragStartRef.current;
    if (!start || start.pointerId !== event.pointerId) return;
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
    dragStartRef.current = null;
    setDragging(false);
  };

  const handleDoubleClick = (event: React.MouseEvent<HTMLImageElement>) => {
    event.stopPropagation();
    if (scaleRef.current > 1.05) {
      resetZoom();
    } else {
      applyZoom(DOUBLE_CLICK_SCALE, event.clientX, event.clientY);
    }
  };

  const handleBackdropClick = () => {
    if (movedRef.current) {
      movedRef.current = false;
      return;
    }
    if (menuOpen) {
      setMenuOpen(false);
      return;
    }
    onClose();
  };

  const zoomPercent = Math.round(scale * 100);
  const zoomed = scale > MIN_SCALE + 0.01;

  return createPortal(
    <div
      className="fixed inset-0 z-[100000] bg-black/85 backdrop-blur-md flex flex-col pt-9 select-none"
      onClick={handleBackdropClick}
    >
      <div
        className="h-14 px-4 flex items-center justify-between gap-3 shrink-0 z-10 pointer-events-none"
      >
        <div
          className="pointer-events-auto max-w-[45%] flex items-center gap-2.5 bg-black/60 backdrop-blur-md border border-white/[0.08] border-t-white/[0.14] rounded-xl px-3.5 py-2 min-w-0"
          onClick={event => event.stopPropagation()}
        >
          <span className="text-xs font-semibold text-white truncate">{name}</span>
          <span className="text-[11px] text-white/50 shrink-0">{sizeLabel}</span>
        </div>

        <div
          className="pointer-events-auto flex items-center gap-1.5"
          onClick={event => event.stopPropagation()}
        >
          <div className="flex items-center bg-black/60 backdrop-blur-md border border-white/[0.08] border-t-white/[0.14] rounded-xl p-1 gap-0.5">
            <button
              type="button"
              onClick={() => applyZoom(scaleRef.current / ZOOM_STEP)}
              disabled={!zoomed}
              className="w-8 h-8 rounded-lg hover:bg-white/[0.1] disabled:opacity-35 text-white flex items-center justify-center transition-colors active:scale-95"
              title={t('chat.zoomOut')}
              aria-label={t('chat.zoomOut')}
            >
              <Minus weight="bold" size={16} />
            </button>
            <button
              type="button"
              onClick={resetZoom}
              className="min-w-[52px] h-8 px-2 rounded-lg hover:bg-white/[0.1] text-xs font-bold text-white/90 tabular-nums transition-colors active:scale-95"
              title={t('chat.zoomReset')}
              aria-label={t('chat.zoomReset')}
            >
              {zoomPercent}%
            </button>
            <button
              type="button"
              onClick={() => applyZoom(scaleRef.current * ZOOM_STEP)}
              disabled={scale >= MAX_SCALE - 0.01}
              className="w-8 h-8 rounded-lg hover:bg-white/[0.1] disabled:opacity-35 text-white flex items-center justify-center transition-colors active:scale-95"
              title={t('chat.zoomIn')}
              aria-label={t('chat.zoomIn')}
            >
              <Plus weight="bold" size={16} />
            </button>
          </div>

          <button
            type="button"
            onClick={onDownload}
            className="w-10 h-10 rounded-xl bg-black/60 backdrop-blur-md border border-white/[0.08] border-t-white/[0.14] hover:bg-surfaceHover/80 text-white flex items-center justify-center transition-colors active:scale-95"
            title={savedPath ? t('chat.openFile') : t('chat.download')}
            aria-label={savedPath ? t('chat.openFile') : t('chat.download')}
          >
            {savedPath ? <ArrowSquareOut weight="bold" size={19} /> : <DownloadSimple weight="bold" size={19} />}
          </button>

          {hasStoredName && (
            <div className="relative">
              <button
                type="button"
                onClick={() => setMenuOpen(open => !open)}
                className="w-10 h-10 rounded-xl bg-black/60 backdrop-blur-md border border-white/[0.08] border-t-white/[0.14] hover:bg-surfaceHover/80 text-white flex items-center justify-center transition-colors active:scale-95"
                title={t('chat.more')}
                aria-label={t('chat.more')}
              >
                <DotsThree weight="bold" size={21} />
              </button>
              {menuOpen && (
                <div className="glass-sheet absolute right-0 top-12 w-48 py-2 rounded-[14px]">
                  <button
                    type="button"
                    onClick={() => { setMenuOpen(false); onDownload(); }}
                    className="w-full text-left px-4 py-2 flex items-center gap-3 text-white font-medium hover:bg-surfaceHover/80 transition-colors select-none"
                  >
                    {savedPath ? <ArrowSquareOut weight="bold" size={16} /> : <DownloadSimple weight="bold" size={16} />}
                    {savedPath ? t('chat.openFile') : t('chat.download')}
                  </button>
                  <button
                    type="button"
                    onClick={() => { setMenuOpen(false); onClearFile(); }}
                    className="w-full text-left px-4 py-2 flex items-center gap-3 text-danger font-medium hover:bg-surfaceHover/80 transition-colors select-none"
                  >
                    <Broom weight="bold" size={16} />{t('chat.clearFile')}
                  </button>
                </div>
              )}
            </div>
          )}

          <button
            type="button"
            onClick={onClose}
            className="w-10 h-10 rounded-xl bg-black/60 backdrop-blur-md border border-white/[0.08] border-t-white/[0.14] hover:bg-surfaceHover/80 text-white flex items-center justify-center transition-colors active:scale-95"
            title={t('common.close')}
            aria-label={t('common.close')}
          >
            <X weight="bold" size={19} />
          </button>
        </div>
      </div>

      <div
        ref={stageRef}
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerEnd}
        onPointerCancel={handlePointerEnd}
        className={`flex-1 min-h-0 flex items-center justify-center overflow-hidden p-4 ${zoomed ? (dragging ? 'cursor-grabbing' : 'cursor-grab') : 'cursor-zoom-in'}`}
        style={{ touchAction: 'none' }}
      >
        <img
          ref={imageRef}
          src={src}
          alt={name}
          draggable={false}
          onClick={event => event.stopPropagation()}
          onDoubleClick={handleDoubleClick}
          className="max-h-full max-w-full object-contain rounded-lg select-none"
          style={{
            transform: `translate3d(${offset.x}px, ${offset.y}px, 0) scale(${scale})`,
            transformOrigin: 'center center',
            transition: dragging ? 'none' : 'transform 140ms cubic-bezier(0.16, 1, 0.3, 1)',
            willChange: 'transform'
          }}
        />
      </div>
    </div>,
    document.body
  );
}
