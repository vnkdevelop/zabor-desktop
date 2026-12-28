import React from 'react';
import { useTranslation } from 'react-i18next';
import { Key, SignOut, Trash } from '@phosphor-icons/react';

interface AccountSettingsTabProps {
  onChangePassword: () => void;
  onDeleteAccount: () => void;
  onLogout: () => void;
}

export const AccountSettingsTab: React.FC<AccountSettingsTabProps> = ({
  onChangePassword,
  onDeleteAccount,
  onLogout,
}) => {
  const { t } = useTranslation();

  return (
    <div className="space-y-6">
      <div>
        <h3 className="text-xs font-medium text-textMuted mb-2">
          {t('settings.account.security', 'безопасность')}
        </h3>
        <div className="glass-row rounded-xl divide-y divide-white/[0.06] overflow-hidden">
          <div className="p-4 flex items-center justify-between gap-4">
            <div className="flex items-center gap-3 min-w-0">
              <Key weight="regular" size={18} className="text-textMuted shrink-0" aria-hidden="true" />
              <div className="min-w-0">
                <p className="font-medium text-white text-[15px] leading-tight">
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
              className="shrink-0 h-9 px-4 rounded-lg text-xs font-medium text-white bg-surface/80 hover:bg-surfaceHover shadow-[inset_0_0_0_1px_var(--z-hair)] transition-colors duration-150 active:scale-[0.98]"
            >
              {t('settings.account.changePasswordBtn', 'изменить')}
            </button>
          </div>

          <div className="p-4 flex items-center justify-between gap-4">
            <div className="flex items-center gap-3 min-w-0">
              <SignOut weight="regular" size={18} className="text-textMuted shrink-0" aria-hidden="true" />
              <div className="min-w-0">
                <p className="font-medium text-white text-[15px] leading-tight">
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
              className="shrink-0 h-9 px-4 rounded-lg text-xs font-medium text-white bg-surface/80 hover:bg-surfaceHover shadow-[inset_0_0_0_1px_var(--z-hair)] transition-colors duration-150 active:scale-[0.98]"
            >
              {t('settings.account.logoutBtn', 'выйти')}
            </button>
          </div>
        </div>
      </div>

      <div>
        <h3 className="text-xs font-medium text-textMuted mb-2">
          {t('settings.account.dangerZone', 'опасная зона')}
        </h3>
        <div className="rounded-xl p-4 bg-danger/[0.05] shadow-[inset_0_0_0_1px_rgb(218_55_60_/_0.22)] flex items-center justify-between gap-4">
          <div className="flex items-center gap-3 min-w-0">
            <Trash weight="regular" size={18} className="text-[rgb(var(--z-danger-text))] shrink-0" aria-hidden="true" />
            <div className="min-w-0">
              <p className="font-medium text-white text-[15px] leading-tight">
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
            className="shrink-0 h-9 px-4 rounded-lg text-xs font-medium text-[rgb(var(--z-danger-text))] bg-danger/10 hover:bg-danger hover:text-white shadow-[inset_0_0_0_1px_rgb(218_55_60_/_0.3)] transition-colors duration-150 active:scale-[0.98]"
          >
            {t('settings.account.deleteAccountBtn', 'удалить')}
          </button>
        </div>
      </div>
    </div>
  );
};
