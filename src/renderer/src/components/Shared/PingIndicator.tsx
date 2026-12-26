import { memo, useEffect, useState } from 'react';
import { WifiHigh as Wifi, WifiSlash as WifiOff } from '@phosphor-icons/react';
import { useTranslation } from 'react-i18next';
import { signalRService, type PingStats } from '../../services/signalr';

function getPingColor(ping: number): string {
  if (ping < 0) return '#ef4444';
  if (ping < 50) return '#22c55e';
  if (ping < 100) return '#84cc16';
  if (ping < 200) return '#eab308';
  return '#ef4444';
}

export const PingIndicator = memo(function PingIndicator() {
  const { t } = useTranslation();
  const [stats, setStats] = useState<PingStats>(() => signalRService.getPingStats());
  const [showTooltip, setShowTooltip] = useState(false);

  useEffect(() => {
    return signalRService.onPingUpdate(() => {
      setStats(signalRService.getPingStats());
    });
  }, []);

  const color = getPingColor(stats.ping);

  return (
    <div
      className="absolute bottom-4 left-4 z-50"
      onMouseEnter={() => setShowTooltip(true)}
      onMouseLeave={() => setShowTooltip(false)}
    >
      <div
        className="w-10 h-10 rounded-full bg-surface/70 flex items-center justify-center cursor-pointer hover:bg-surfaceHover/80 transition-colors active:scale-[0.98]"
        style={{ color }}
      >
        {stats.ping < 0 ? <WifiOff weight="bold" size={18} /> : <Wifi weight="bold" size={18} />}
      </div>
      {showTooltip && (
        <div className="absolute bottom-12 left-0 glass-sheet border border-white/[0.07] border-t-white/[0.14] rounded-xl px-4 py-2 whitespace-nowrap">
          <div className="text-xs text-textMuted mb-1 font-bold tracking-wider">{t('main.voice.ping')}</div>
          <div className="font-bold" style={{ color }}>
            {stats.ping < 0 ? t('main.voice.offline') : t('main.voice.pingValue', { ping: stats.ping })}
          </div>
        </div>
      )}
    </div>
  );
});
