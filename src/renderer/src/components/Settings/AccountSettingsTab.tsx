import React, { useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Check, Copy, Key, PencilSimple, SignOut, Trash } from '@phosphor-icons/react';
import type { User } from '../../store/useAppStore';
import { AvatarImg } from '../Shared/AvatarImg';

interface AccountSettingsTabProps {
  user: User | null;
  serverConnected: boolean;
  onEditProfile: () => void;
  onChangePassword: () => void;
  onDeleteAccount: () => void;
  onLogout: () => void;
}

export const AccountSettingsTab: React.FC<AccountSettingsTabProps> = ({
  user,
  serverConnected,
  onEditProfile,
  onChangePassword,
  onDeleteAccount,
  onLogout,
}) => {
  const { t } = useTranslation();
  const [copied, setCopied] = useState(false);
  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current) clearTimeout(copyTimerRef.current);
    };
  }, []);

  const handleCopyLogin = () => {
    if (!user?.username) return;
    navigator.clipboard.writeText(user.username).catch(() => undefined);
    setCopied(true);
    if (copyTimerRef.current) clearTimeout(copyTimerRef.current);
    copyTimerRef.current = setTimeout(() => {
      setCopied(false);
      copyTimerRef.current = null;
    }, 1800);
  };

  return (
    <div className="space-y-6">
      {user && (
        <div className="glass-row rounded-xl p-4 flex items-center gap-3.5">
          <div className="relative shrink-0">
            <AvatarImg src={user.avatarBase64} size={48} bgColor={user.avatarColor} />
            <span
              className={`absolute -bottom-0.5 -right-0.5 w-3.5 h-3.5 rounded-full border-[3px] border-[#1c1c20] ${
                serverConnected ? 'bg-success' : 'bg-textMuted/50'
              }`}
            />
          </div>

          <div className="flex-1 min-w-0">
            <p className="text-[15px] font-bold text-white truncate leading-tight">
              {user.displayName}
            </p>
            <button
              type="button"
              onClick={handleCopyLogin}
              title={t('settings.account.copyLogin', 'скопировать логин')}
              className={`mt-1 inline-flex items-center gap-1.5 text-xs font-medium transition-colors duration-150 ${
                copied ? 'text-success' : 'text-textMuted hover:text-primaryText'
              }`}
            >
              <span className="truncate">
                {copied ? t('settings.account.loginCopied', 'скопировано!') : `@${user.username}`}
              </span>
              {copied ? <Check weight="bold" size={12} /> : <Copy weight="bold" size={12} />}
            </button>
          </div>

          <button
            type="button"
            onClick={onEditProfile}
            className="shrink-0 inline-flex items-center gap-1.5 px-3 py-2 rounded-xl text-xs font-bold text-white bg-surface/80 hover:bg-surfaceHover border border-white/[0.08] transition-colors duration-150 active:scale-[0.98]"
          >
            <PencilSimple weight="bold" size={14} />
            <span>{t('settings.account.editProfile', 'профиль')}</span>
          </button>
        </div>
      )}

      <div>
        <label className="text-xs font-bold text-textMuted mb-2.5 block tracking-wider">
          {t('settings.account.security', 'безопасность')}
        </label>
        <div className="glass-row rounded-xl divide-y divide-white/[0.06] overflow-hidden">
          <div className="p-4 flex items-center justify-between gap-4">
            <div className="flex items-center gap-3.5 min-w-0">
              <div className="w-9 h-9 rounded-lg bg-primary/15 text-primaryText flex items-center justify-center shrink-0">
                <Key weight="bold" size={18} />
              </div>
              <div className="min-w-0">
                <p className="font-semibold text-white text-[15px] leading-tight">
                  {t('settings.account.passwordLabel', 'пароль')}
                </p>
                <p className="text-xs text-textMuted mt-1 leading-snug">
                  {t('settings.account.passwordDesc', 'обновите пароль для входа в аккаунт')}
                </p>
              </div>
            </div>
            <button
              type="button"
              onClick={onChangePassword}
              className="shrink-0 px-3.5 py-2 rounded-xl text-xs font-bold text-white bg-surface/80 hover:bg-surfaceHover border border-white/[0.08] transition-colors duration-150 active:scale-[0.98]"
            >
              {t('settings.account.changePasswordBtn', 'изменить')}
            </button>
          </div>

          <div className="p-4 flex items-center justify-between gap-4">
            <div className="flex items-center gap-3.5 min-w-0">
              <div className="w-9 h-9 rounded-lg bg-white/[0.06] text-white/80 flex items-center justify-center shrink-0">
                <SignOut weight="bold" size={18} />
              </div>
              <div className="min-w-0">
                <p className="font-semibold text-white text-[15px] leading-tight">
                  {t('settings.account.sessionLabel', 'текущая сессия')}
                </p>
                <p className="text-xs text-textMuted mt-1 leading-snug">
                  {t('settings.account.sessionDesc', 'выйти из аккаунта на этом устройстве')}
                </p>
              </div>
            </div>
            <button
              type="button"
              onClick={onLogout}
              className="shrink-0 px-3.5 py-2 rounded-xl text-xs font-bold text-white bg-surface/80 hover:bg-white/[0.12] border border-white/[0.08] transition-colors duration-150 active:scale-[0.98]"
            >
              {t('settings.account.logoutBtn', 'выйти')}
            </button>
          </div>
        </div>
      </div>

      <div>
        <label className="text-xs font-bold text-danger/85 mb-2.5 block tracking-wider">
          {t('settings.account.dangerZone', 'опасная зона')}
        </label>
        <div className="rounded-xl p-4 bg-danger/[0.06] border border-danger/20 flex items-center justify-between gap-4">
          <div className="flex items-center gap-3.5 min-w-0">
            <div className="w-9 h-9 rounded-lg bg-danger/15 text-danger flex items-center justify-center shrink-0">
              <Trash weight="bold" size={18} />
            </div>
            <div className="min-w-0">
              <p className="font-semibold text-white text-[15px] leading-tight">
                {t('settings.account.deleteAccountLabel', 'удалить аккаунт')}
              </p>
              <p className="text-xs text-textMuted mt-1 leading-snug">
                {t('settings.account.deleteAccountDesc', 'навсегда удалить профиль, друзей и каналы')}
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={onDeleteAccount}
            className="shrink-0 px-3.5 py-2 rounded-xl text-xs font-bold text-danger bg-danger/15 hover:bg-danger hover:text-white border border-danger/30 transition-colors duration-150 active:scale-[0.98]"
          >
            {t('settings.account.deleteAccountBtn', 'удалить')}
          </button>
        </div>
      </div>
    </div>
  );
};
