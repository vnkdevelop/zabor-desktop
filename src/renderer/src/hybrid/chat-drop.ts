import { useLayoutEffect, useRef, useState, type RefObject } from 'react';

type Selection = { owner: string; peer: string; generation: number; dropId: string; names: string[] };
type DropEvent = {
  kind: 'over' | 'drop' | 'leave';
  position: { x: number; y: number } | null;
  selection: Selection | null;
};

function discard({ owner, generation, dropId }: Selection): void {
  void window.__TAURI__.core.invoke('account_action', {
    request: { kind: 'discard-dropped-files', owner, generation, dropId },
  }).catch(() => undefined);
}

export function useNativeChatDrop(root: RefObject<HTMLDivElement>, owner: string, peer: string) {
  const [dragging, setDragging] = useState(false);
  const [pending, setPending] = useState<Selection | null>(null);
  const pendingRef = useRef<Selection | null>(null);

  useLayoutEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    setDragging(false);
    setPending(null);
    const resetDrag = () => setDragging(false);
    window.addEventListener('blur', resetDrag);
    void window.__TAURI__?.event.listen<DropEvent>('hybrid-chat-file-drop', ({ payload }) => {
      if (disposed || !payload) return;
      const position = payload.position;
      const target = position && document.elementFromPoint(position.x / window.devicePixelRatio, position.y / window.devicePixelRatio);
      const inside = !!target && !!root.current?.contains(target);
      setDragging(payload.kind === 'over' && inside);
      if (payload.kind !== 'drop') return;
      const selection = payload.selection;
      if (selection && (!inside || selection.owner !== owner || selection.peer !== peer)) {
        discard(selection);
        pendingRef.current = null;
        setPending(null);
      } else if (inside) {
        if (pendingRef.current) discard(pendingRef.current);
        pendingRef.current = selection;
        setPending(selection);
      }
    }).then(dispose => {
      if (disposed) dispose();
      else unlisten = dispose;
    }).catch(() => { if (!disposed) resetDrag(); });
    return () => {
      disposed = true;
      unlisten?.();
      window.removeEventListener('blur', resetDrag);
      if (pendingRef.current) discard(pendingRef.current);
      pendingRef.current = null;
    };
  }, [root, owner, peer]);

  return {
    dragging,
    selection: pending?.owner === owner && pending.peer === peer ? pending : null,
    clear: () => { pendingRef.current = null; setPending(null); },
    cancel: () => { if (pendingRef.current) discard(pendingRef.current); pendingRef.current = null; setPending(null); },
  };
}
