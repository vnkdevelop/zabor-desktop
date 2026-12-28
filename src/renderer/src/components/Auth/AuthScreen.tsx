import React, { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import {
  ArrowLeft,
  ArrowsClockwise,
  Camera,
  Check,
  Eye,
  EyeSlash,
  X,
} from '@phosphor-icons/react';
import { TitleBar } from '../Layout/TitleBar';
import { AvatarImg } from '../Shared/AvatarImg';
import { animate, DUR, EASE, EASE_OUT, enter, play, prefersReducedMotion, utils } from '../../lib/anime';

export type AuthStep = 'login' | 'register' | 'setup';

export type LoginAvailabilityStatus =
  | 'idle'
  | 'invalid'
  | 'checking'
  | 'available'
  | 'taken'
  | 'throttled'
  | 'offline';

export interface LoginAvailabilityResult {
  status: 'available' | 'taken' | 'throttled' | 'offline';
  message?: string;
}

interface AuthScreenProps {
  authStep: AuthStep;
  setAuthStep: React.Dispatch<React.SetStateAction<AuthStep>>;
  login: string;
  setLogin: (value: string) => void;
  password: string;
  setPassword: (value: string) => void;
  showPassword: boolean;
  setShowPassword: (value: boolean) => void;
  displayName: string;
  setDisplayName: (value: string) => void;
  avatarBase64: string | null;
  setAvatarBase64: (value: string | null) => void;
  avatarColor: string;
  setAvatarColor: (value: string) => void;
  captchaData: { id: string; imageBase64: string } | null;
  captchaAnswer: string;
  setCaptchaAnswer: (value: string) => void;
  isCaptchaLoading: boolean;
  fetchCaptcha: () => void;
  error: string;
  setError: (value: string) => void;
  isLoading: boolean;
  validateInput: (value: string) => string;
  validateName: (value: string) => string;
  onCheckLoginAvailability: (username: string) => Promise<LoginAvailabilityResult>;
  onLoginSubmit: () => Promise<'ok' | 'not_found' | 'invalid_password' | 'error'>;
  onRegisterSubmit: () => Promise<'ok' | 'login_taken' | 'captcha_error' | 'error'>;
  onAvatarFileChange: (e: React.ChangeEvent<HTMLInputElement>) => void;
  renderCropper: () => React.ReactNode;
  loginInputRef: React.RefObject<HTMLInputElement>;
  passwordInputRef: React.RefObject<HTMLInputElement>;
}

const AVATAR_SWATCHES = [
  '#C81E70',
  '#7C3AED',
  '#2563EB',
  '#0D9488',
  '#16A34A',
  '#D97706',
  '#DC2626',
];

const ASCII_ALLOWED = /^[a-zA-Z0-9!@#$%^&*()_+={}\[\]:;"'<>,.?/\\|-]*$/;

export const AuthScreen: React.FC<AuthScreenProps> = ({
  authStep,
  setAuthStep,
  login,
  setLogin,
  password,
  setPassword,
  showPassword,
  setShowPassword,
  displayName,
  setDisplayName,
  avatarBase64,
  setAvatarBase64,
  avatarColor,
  setAvatarColor,
  captchaData,
  captchaAnswer,
  setCaptchaAnswer,
  isCaptchaLoading,
  fetchCaptcha,
  error,
  setError,
  isLoading,
  validateInput,
  validateName,
  onCheckLoginAvailability,
  onLoginSubmit,
  onRegisterSubmit,
  onAvatarFileChange,
  renderCropper,
  loginInputRef,
  passwordInputRef,
}) => {
  const { t } = useTranslation();

  const [confirmPassword, setConfirmPassword] = useState('');
  const [loginTouched, setLoginTouched] = useState(false);
  const [passwordTouched, setPasswordTouched] = useState(false);
  const [confirmTouched, setConfirmTouched] = useState(false);
  const [isVerifyingLogin, setIsVerifyingLogin] = useState(false);
  const [accountNotFoundFor, setAccountNotFoundFor] = useState<string | null>(null);
  const [displayNameDirty, setDisplayNameDirty] = useState(false);
  const [fieldError, setFieldError] = useState<
    'login' | 'password' | 'confirm' | 'displayName' | 'captcha' | null
  >(null);
  const [loginCheck, setLoginCheck] = useState<{
    username: string;
    status: LoginAvailabilityStatus;
    message?: string;
  }>({ username: '', status: 'idle' });

  const cardRef = useRef<HTMLDivElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  const errorRef = useRef<HTMLParagraphElement>(null);
  const confirmInputRef = useRef<HTMLInputElement>(null);
  const displayNameInputRef = useRef<HTMLInputElement>(null);
  const prevStepRef = useRef<AuthStep | null>(null);
  const prevErrorRef = useRef<string>('');
  const availabilityReqRef = useRef(0);
  const verifiedLoginRef = useRef<{ username: string; status: 'available' | 'taken' } | null>(null);

  const busy = isLoading || isVerifyingLogin;
  const activeTab: 'login' | 'register' = authStep === 'login' ? 'login' : 'register';

  useEffect(() => {
    const card = cardRef.current;
    if (card && !prefersReducedMotion()) void enter(card, { y: 12, scale: 0.98, duration: 280 });
  }, []);

  useLayoutEffect(() => {
    const body = bodyRef.current;
    const prev = prevStepRef.current;
    prevStepRef.current = authStep;
    if (prev === null || prev === authStep || !body) return;
    const order: AuthStep[] = ['login', 'register', 'setup'];
    const dir = order.indexOf(authStep) > order.indexOf(prev) ? 16 : -16;
    if (prefersReducedMotion()) {
      utils.set(body, { translateX: 0, opacity: 1 });
      return;
    }
    utils.set(body, { translateX: dir, opacity: 0 });
    void play(body, { translateX: [dir, 0], opacity: [0, 1], duration: DUR.base, ease: EASE });
  }, [authStep]);

  const triggerShake = useCallback(() => {
    const card = cardRef.current;
    if (card && !prefersReducedMotion()) {
      animate(card, { translateX: [0, -6, 6, -4, 4, 0], duration: 320, ease: EASE_OUT });
    }
  }, []);

  useEffect(() => {
    const el = errorRef.current;
    const prev = prevErrorRef.current;
    prevErrorRef.current = error;
    if (!error || error === prev) return;
    if (el && !prefersReducedMotion()) {
      utils.set(el, { opacity: 0, translateY: -4 });
      void play(el, { opacity: [0, 1], translateY: [-4, 0], duration: DUR.base, ease: EASE });
    }
    triggerShake();
  }, [error, triggerShake]);

  useEffect(() => {
    if (authStep === 'setup') {
      requestAnimationFrame(() => displayNameInputRef.current?.focus());
    }
  }, [authStep]);

  useEffect(() => {
    if (authStep !== 'register') return;
    const reqId = ++availabilityReqRef.current;

    if (!login) {
      setLoginCheck({ username: '', status: 'idle' });
      return;
    }

    const validationMsg = validateInput(login);
    if (validationMsg) {
      setLoginCheck({ username: login, status: 'invalid', message: validationMsg });
      return;
    }

    if (verifiedLoginRef.current && verifiedLoginRef.current.username === login) {
      setLoginCheck({ username: login, status: verifiedLoginRef.current.status });
      return;
    }

    setLoginCheck({ username: login, status: 'checking' });

    const timer = setTimeout(async () => {
      try {
        const result = await onCheckLoginAvailability(login);
        if (availabilityReqRef.current !== reqId) return;
        if (result.status === 'available' || result.status === 'taken') {
          verifiedLoginRef.current = { username: login, status: result.status };
        }
        setLoginCheck({ username: login, status: result.status, message: result.message });
      } catch {
        if (availabilityReqRef.current !== reqId) return;
        setLoginCheck({ username: login, status: 'offline' });
      }
    }, 650);

    return () => {
      clearTimeout(timer);
    };
  }, [authStep, login, validateInput, onCheckLoginAvailability]);

  const switchMode = useCallback(
    (target: 'login' | 'register', presetAvailability?: 'available' | 'taken') => {
      if (busy) return;
      setError('');
      setFieldError(null);
      setAccountNotFoundFor(null);
      setLoginTouched(false);
      setPasswordTouched(false);
      setConfirmTouched(false);
      if (target === 'login') {
        setConfirmPassword('');
        setAuthStep('login');
        requestAnimationFrame(() => {
          if (login.length >= 4) passwordInputRef.current?.focus();
          else loginInputRef.current?.focus();
        });
      } else {
        if (presetAvailability && login) {
          verifiedLoginRef.current = { username: login, status: presetAvailability };
          setLoginCheck({ username: login, status: presetAvailability });
        }
        setAuthStep('register');
        requestAnimationFrame(() => {
          if (presetAvailability === 'available' && password.length >= 4) {
            confirmInputRef.current?.focus();
          } else if (presetAvailability === 'available') {
            passwordInputRef.current?.focus();
          } else {
            loginInputRef.current?.focus();
          }
        });
      }
    },
    [busy, login, password, setAuthStep, setError, loginInputRef, passwordInputRef]
  );

  const handleLoginChange = (value: string) => {
    if (verifiedLoginRef.current && verifiedLoginRef.current.username !== value) {
      verifiedLoginRef.current = null;
    }
    setLogin(value);
    if (accountNotFoundFor && accountNotFoundFor !== value) {
      setAccountNotFoundFor(null);
      if (fieldError === 'login') setFieldError(null);
    }
    if (fieldError === 'login') setFieldError(null);
    if (error) setError('');
  };

  const handlePasswordChange = (value: string) => {
    setPassword(value);
    if (fieldError === 'password' || fieldError === 'confirm') setFieldError(null);
    if (error) setError('');
  };

  const handleConfirmPasswordChange = (value: string) => {
    setConfirmPassword(value);
    if (fieldError === 'confirm') setFieldError(null);
    if (error) setError('');
  };

  const submitLogin = async () => {
    if (busy) return;
    setError('');
    setFieldError(null);
    setAccountNotFoundFor(null);

    const loginErr = validateInput(login);
    if (loginErr) {
      setFieldError('login');
      setError(`${t('auth.login')}: ${loginErr}`);
      loginInputRef.current?.focus();
      return;
    }
    const passErr = validateInput(password);
    if (passErr) {
      setFieldError('password');
      setError(`${t('auth.password')}: ${passErr}`);
      passwordInputRef.current?.focus();
      return;
    }

    const outcome = await onLoginSubmit();
    if (outcome === 'not_found') {
      setFieldError('login');
      setAccountNotFoundFor(login);
      triggerShake();
    } else if (outcome === 'invalid_password') {
      setFieldError('password');
      passwordInputRef.current?.focus();
    }
  };

  const submitRegisterStep1 = async () => {
    if (busy) return;
    setError('');
    setFieldError(null);
    setLoginTouched(true);
    setPasswordTouched(true);
    setConfirmTouched(true);

    const loginErr = validateInput(login);
    if (loginErr) {
      setFieldError('login');
      setError(`${t('auth.login')}: ${loginErr}`);
      loginInputRef.current?.focus();
      return;
    }
    const passErr = validateInput(password);
    if (passErr) {
      setFieldError('password');
      setError(`${t('auth.password')}: ${passErr}`);
      passwordInputRef.current?.focus();
      return;
    }
    if (confirmPassword !== password) {
      setFieldError('confirm');
      setError(t('auth.passwordsMismatch', 'пароли не совпадают'));
      confirmInputRef.current?.focus();
      return;
    }

    if (loginCheck.username === login && loginCheck.status === 'taken') {
      setFieldError('login');
      setError(t('auth.loginTaken', 'логин уже занят'));
      triggerShake();
      loginInputRef.current?.focus();
      return;
    }

    if (loginCheck.username !== login || loginCheck.status !== 'available') {
      setIsVerifyingLogin(true);
      const reqId = ++availabilityReqRef.current;
      try {
        const result = await onCheckLoginAvailability(login);
        if (availabilityReqRef.current !== reqId) return;
        if (result.status === 'taken') {
          verifiedLoginRef.current = { username: login, status: 'taken' };
          setLoginCheck({ username: login, status: 'taken' });
          setFieldError('login');
          setError(t('auth.loginTaken', 'логин уже занят'));
          loginInputRef.current?.focus();
          return;
        }
        if (result.status === 'throttled') {
          setLoginCheck({ username: login, status: 'throttled', message: result.message });
          setError(result.message ?? t('validation.networkError'));
          return;
        }
        if (result.status === 'offline') {
          setLoginCheck({ username: login, status: 'offline' });
          setError(t('validation.connectionError'));
          return;
        }
        verifiedLoginRef.current = { username: login, status: 'available' };
        setLoginCheck({ username: login, status: 'available' });
      } finally {
        setIsVerifyingLogin(false);
      }
    }

    if (!displayNameDirty || !displayName.trim()) {
      setDisplayName(login.slice(0, 20));
    }
    setCaptchaAnswer('');
    setError('');
    setFieldError(null);
    setAuthStep('setup');
  };

  const submitRegisterStep2 = async () => {
    if (busy) return;
    setError('');
    setFieldError(null);

    const nameErr = validateName(displayName);
    if (nameErr) {
      setFieldError('displayName');
      setError(nameErr);
      displayNameInputRef.current?.focus();
      return;
    }
    if (!captchaAnswer.trim()) {
      setFieldError('captcha');
      setError(t('validation.captchaRequired'));
      return;
    }

    const outcome = await onRegisterSubmit();
    if (outcome === 'login_taken') {
      verifiedLoginRef.current = { username: login, status: 'taken' };
      setLoginCheck({ username: login, status: 'taken' });
      setFieldError('login');
      setAuthStep('register');
      setError(t('auth.loginTaken', 'логин уже занят'));
    } else if (outcome === 'captcha_error') {
      setFieldError('captcha');
    }
  };

  const handleBackToCredentials = () => {
    if (busy) return;
    setError('');
    setFieldError(null);
    setAuthStep('register');
  };

  const loginHasIllegalChars = login.length > 0 && !ASCII_ALLOWED.test(login);
  const passwordHasIllegalChars = password.length > 0 && !ASCII_ALLOWED.test(password);
  const passwordValidation = password.length > 0 ? validateInput(password) : '';
  const passwordsMatch =
    confirmPassword.length > 0 && password.length > 0 && confirmPassword === password;
  const passwordsMismatch =
    confirmPassword.length > 0 && confirmPassword !== password;

  const isCurrentLoginCheck = loginCheck.username === login;
  const currentLoginStatus: LoginAvailabilityStatus = isCurrentLoginCheck
    ? loginCheck.status
    : 'idle';

  const registerStep1Blocked = busy || currentLoginStatus === 'taken';
  const showNotFoundInline = Boolean(accountNotFoundFor && accountNotFoundFor === login);

  const subtitle =
    authStep === 'login'
      ? t('auth.loginSubtitle', 'вход в аккаунт')
      : authStep === 'register'
        ? t('auth.registerSubtitle', 'создание нового аккаунта')
        : t('auth.setupSubtitle', 'настройка профиля');

  const loginFieldStateClass =
    fieldError === 'login' || (authStep === 'register' && currentLoginStatus === 'taken')
      ? 'glass-field-danger'
      : authStep === 'register' && currentLoginStatus === 'available'
        ? 'glass-field-success'
        : 'focus:ring-2 focus:ring-primary';

  const passwordFieldStateClass =
    fieldError === 'password' || (authStep === 'register' && passwordHasIllegalChars)
      ? 'glass-field-danger'
      : 'focus:ring-2 focus:ring-primary';

  const confirmFieldStateClass =
    fieldError === 'confirm' || (authStep === 'register' && passwordsMismatch && confirmTouched)
      ? 'glass-field-danger'
      : authStep === 'register' && passwordsMatch
        ? 'glass-field-success'
        : 'focus:ring-2 focus:ring-primary';

  return (
    <div className="fixed inset-0 z-[100000] flex flex-col bg-appBg text-textMain select-none">
      <TitleBar />
      <div className="flex-1 flex items-center justify-center p-4 overflow-y-auto">
        <div
          ref={cardRef}
          className="glass-modal w-[420px] max-w-[calc(100vw-2rem)] p-8 flex flex-col"
        >
          <div className="mb-6">
            {authStep === 'setup' && (
              <div className="flex items-center justify-between mb-4">
                <button
                  type="button"
                  onClick={handleBackToCredentials}
                  disabled={busy}
                  className="inline-flex items-center gap-1.5 text-xs font-medium text-textMuted hover:text-white transition-colors duration-150 disabled:opacity-40"
                >
                  <ArrowLeft weight="bold" size={14} aria-hidden="true" />
                  <span>{t('auth.back', 'назад')}</span>
                </button>
                <span className="text-xs font-normal text-textMuted tabular-nums">
                  {t('auth.stepIndicator', { current: 2, total: 2 })}
                </span>
              </div>
            )}

            <h1 className="text-[32px] font-black text-center tracking-[0.04em] text-white leading-none">
              zabor
            </h1>
            <p className="text-sm text-textMuted text-center mt-2">{subtitle}</p>
          </div>

          {authStep !== 'setup' && (
            <div
              role="tablist"
              className="relative grid grid-cols-2 p-1 rounded-xl bg-black/35 shadow-[inset_0_0_0_1px_var(--z-hair)] mb-6"
            >
              <div
                aria-hidden="true"
                className="pointer-events-none absolute top-1 bottom-1 left-1 w-[calc(50%-4px)] rounded-lg bg-primary/90 transition-transform duration-200 ease-[cubic-bezier(0.16,1,0.3,1)]"
                style={{
                  transform: activeTab === 'register' ? 'translate3d(100%, 0, 0)' : 'translate3d(0, 0, 0)',
                }}
              />
              <button
                type="button"
                role="tab"
                aria-selected={activeTab === 'login'}
                disabled={busy}
                onClick={() => switchMode('login')}
                className={`relative z-10 h-9 text-sm font-medium rounded-lg transition-colors duration-150 ${
                  activeTab === 'login' ? 'text-white' : 'text-textMuted hover:text-white'
                }`}
              >
                {t('auth.tabLogin', 'вход')}
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={activeTab === 'register'}
                disabled={busy}
                onClick={() => switchMode('register')}
                className={`relative z-10 h-9 text-sm font-medium rounded-lg transition-colors duration-150 ${
                  activeTab === 'register' ? 'text-white' : 'text-textMuted hover:text-white'
                }`}
              >
                {t('auth.tabRegister', 'регистрация')}
              </button>
            </div>
          )}

          <div ref={bodyRef} className="flex flex-col">
            {authStep === 'login' && (
              <div className="flex flex-col">
                <label htmlFor="auth-login" className="text-xs font-medium text-textMuted mb-2">
                  {t('auth.login')}
                </label>
                <input
                  id="auth-login"
                  ref={loginInputRef}
                  type="text"
                  autoComplete="username"
                  value={login}
                  onChange={e => handleLoginChange(e.target.value)}
                  onKeyDown={e => e.key === 'Enter' && void submitLogin()}
                  disabled={busy}
                  maxLength={25}
                  placeholder={t('auth.loginPlaceholder', 'введите логин')}
                  aria-invalid={fieldError === 'login'}
                  className={`h-12 glass-field text-white placeholder:text-textMuted/70 rounded-xl px-3 outline-none disabled:opacity-60 disabled:cursor-not-allowed transition-colors duration-150 ${loginFieldStateClass}`}
                />
                <div
                  aria-live="polite"
                  className="min-h-[20px] mt-1.5 mb-3 flex flex-col items-start gap-0.5"
                >
                  {showNotFoundInline ? (
                    <>
                      <span className="text-xs text-[rgb(var(--z-danger-text))] font-normal leading-tight">
                        {t('auth.accountNotFoundInline', 'аккаунт с таким логином не найден')}
                      </span>
                      <button
                        type="button"
                        onClick={() => switchMode('register')}
                        className="text-xs font-normal text-textMuted hover:text-primaryText underline underline-offset-2 decoration-white/20 hover:decoration-primaryText/60 transition-colors duration-150 leading-tight"
                      >
                        {t('auth.registerLink', 'зарегистрироваться')}
                      </button>
                    </>
                  ) : null}
                </div>

                <label htmlFor="auth-password" className="text-xs font-medium text-textMuted mb-2">
                  {t('auth.password')}
                </label>
                <div className="relative mb-5">
                  <input
                    id="auth-password"
                    ref={passwordInputRef}
                    type={showPassword ? 'text' : 'password'}
                    autoComplete="current-password"
                    value={password}
                    onChange={e => handlePasswordChange(e.target.value)}
                    onKeyDown={e => e.key === 'Enter' && void submitLogin()}
                    disabled={busy}
                    maxLength={25}
                    placeholder={t('auth.passwordPlaceholder', 'введите пароль')}
                    aria-invalid={fieldError === 'password'}
                    className={`w-full h-12 glass-field text-white placeholder:text-textMuted/70 rounded-xl px-3 pr-11 outline-none disabled:opacity-60 disabled:cursor-not-allowed transition-colors duration-150 ${passwordFieldStateClass}`}
                  />
                  <button
                    type="button"
                    onClick={() => setShowPassword(!showPassword)}
                    disabled={busy}
                    aria-label={
                      showPassword
                        ? t('settings.privacy.hidePassword', 'скрыть пароль')
                        : t('settings.privacy.showPassword', 'показать пароль')
                    }
                    title={
                      showPassword
                        ? t('settings.privacy.hidePassword', 'скрыть пароль')
                        : t('settings.privacy.showPassword', 'показать пароль')
                    }
                    className="absolute right-2.5 top-2.5 p-1 rounded-lg text-textMuted hover:text-white hover:bg-white/[0.06] transition-colors duration-150 disabled:opacity-40"
                  >
                    {showPassword ? <EyeSlash weight="regular" size={20} /> : <Eye weight="regular" size={20} />}
                  </button>
                </div>

                {error && (
                  <p
                    ref={errorRef}
                    role="alert"
                    className="text-[rgb(var(--z-danger-text))] text-sm font-medium text-center mb-4"
                  >
                    {error}
                  </p>
                )}

                <button
                  type="button"
                  onClick={() => void submitLogin()}
                  disabled={busy}
                  className="w-full h-12 bg-primary/90 hover:bg-primaryHover active:bg-primaryActive text-white font-medium rounded-xl disabled:opacity-50 disabled:cursor-not-allowed active:scale-[0.98] transition-colors duration-150"
                >
                  {isLoading ? t('auth.signingIn', 'входим...') : t('auth.signIn', 'войти')}
                </button>
              </div>
            )}

            {authStep === 'register' && (
              <div className="flex flex-col">
                <div className="flex items-center justify-between mb-2">
                  <label htmlFor="auth-reg-login" className="text-xs font-medium text-textMuted">
                    {t('auth.login')}
                  </label>
                  <span className="text-xs text-textMuted/80 tabular-nums">{login.length}/25</span>
                </div>
                <div className="relative">
                  <input
                    id="auth-reg-login"
                    ref={loginInputRef}
                    type="text"
                    autoComplete="username"
                    value={login}
                    onChange={e => handleLoginChange(e.target.value)}
                    onBlur={() => setLoginTouched(true)}
                    onKeyDown={e => e.key === 'Enter' && void submitRegisterStep1()}
                    disabled={busy}
                    maxLength={25}
                    placeholder={t('auth.loginPlaceholder', 'введите логин')}
                    aria-invalid={fieldError === 'login' || currentLoginStatus === 'taken'}
                    className={`w-full h-12 glass-field text-white placeholder:text-textMuted/70 rounded-xl px-3 pr-10 outline-none disabled:opacity-60 disabled:cursor-not-allowed transition-colors duration-150 ${loginFieldStateClass}`}
                  />
                  <div className="pointer-events-none absolute right-3 top-1/2 -translate-y-1/2 flex items-center justify-center">
                    {currentLoginStatus === 'checking' && (
                      <span className="w-4 h-4 border-2 border-primary border-t-transparent rounded-full animate-spin" />
                    )}
                    {currentLoginStatus === 'available' && (
                      <Check weight="bold" size={16} className="text-success" aria-hidden="true" />
                    )}
                    {currentLoginStatus === 'taken' && (
                      <X weight="bold" size={16} className="text-[rgb(var(--z-danger-text))]" aria-hidden="true" />
                    )}
                  </div>
                </div>

                <div
                  aria-live="polite"
                  className="min-h-[20px] mt-1.5 mb-3 flex items-center justify-between gap-2"
                >
                  {currentLoginStatus === 'checking' ? (
                    <span className="text-xs text-textMuted">
                      {t('auth.checkingLogin', 'проверяем доступность логина...')}
                    </span>
                  ) : currentLoginStatus === 'available' ? (
                    <span className="text-xs text-success font-medium">
                      {t('auth.loginAvailable', 'логин свободен')}
                    </span>
                  ) : currentLoginStatus === 'taken' ? (
                    <>
                      <span className="text-xs text-[rgb(var(--z-danger-text))] font-medium">
                        {t('auth.loginTaken', 'логин уже занят')}
                      </span>
                      <button
                        type="button"
                        onClick={() => switchMode('login')}
                        className="text-xs font-medium text-primaryText hover:text-white transition-colors duration-150 shrink-0"
                      >
                        {t('auth.switchToLogin', 'войти')}
                      </button>
                    </>
                  ) : currentLoginStatus === 'throttled' ? (
                    <span className="text-xs text-warning font-medium">
                      {loginCheck.message ?? t('validation.networkError')}
                    </span>
                  ) : currentLoginStatus === 'offline' ? (
                    <span className="text-xs text-textMuted">
                      {t('auth.loginCheckOffline', 'проверим доступность при продолжении')}
                    </span>
                  ) : currentLoginStatus === 'invalid' && (loginHasIllegalChars || loginTouched) ? (
                    <span className="text-xs text-[rgb(var(--z-danger-text))] font-medium">
                      {loginCheck.message}
                    </span>
                  ) : (
                    <span className="text-xs text-textMuted/80">
                      {t('auth.loginRules', 'от 4 до 25 символов, латиница и цифры')}
                    </span>
                  )}
                </div>

                <div className="flex items-center justify-between mb-2">
                  <label htmlFor="auth-reg-password" className="text-xs font-medium text-textMuted">
                    {t('auth.password')}
                  </label>
                  <span className="text-xs text-textMuted/80 tabular-nums">{password.length}/25</span>
                </div>
                <div className="relative">
                  <input
                    id="auth-reg-password"
                    ref={passwordInputRef}
                    type={showPassword ? 'text' : 'password'}
                    autoComplete="new-password"
                    value={password}
                    onChange={e => handlePasswordChange(e.target.value)}
                    onBlur={() => setPasswordTouched(true)}
                    onKeyDown={e => e.key === 'Enter' && void submitRegisterStep1()}
                    disabled={busy}
                    maxLength={25}
                    placeholder={t('auth.passwordPlaceholder', 'введите пароль')}
                    aria-invalid={fieldError === 'password'}
                    className={`w-full h-12 glass-field text-white placeholder:text-textMuted/70 rounded-xl px-3 pr-11 outline-none disabled:opacity-60 disabled:cursor-not-allowed transition-colors duration-150 ${passwordFieldStateClass}`}
                  />
                  <button
                    type="button"
                    onClick={() => setShowPassword(!showPassword)}
                    disabled={busy}
                    aria-label={
                      showPassword
                        ? t('settings.privacy.hidePassword', 'скрыть пароль')
                        : t('settings.privacy.showPassword', 'показать пароль')
                    }
                    title={
                      showPassword
                        ? t('settings.privacy.hidePassword', 'скрыть пароль')
                        : t('settings.privacy.showPassword', 'показать пароль')
                    }
                    className="absolute right-2.5 top-2.5 p-1 rounded-lg text-textMuted hover:text-white hover:bg-white/[0.06] transition-colors duration-150 disabled:opacity-40"
                  >
                    {showPassword ? <EyeSlash weight="regular" size={20} /> : <Eye weight="regular" size={20} />}
                  </button>
                </div>

                <div className="min-h-[20px] mt-1.5 mb-3">
                  {passwordValidation && (passwordHasIllegalChars || passwordTouched) ? (
                    <span className="text-xs text-[rgb(var(--z-danger-text))] font-medium">
                      {passwordValidation}
                    </span>
                  ) : (
                    <span className="text-xs text-textMuted/80">
                      {t('auth.passwordRules', 'от 4 до 25 символов, латиница и цифры')}
                    </span>
                  )}
                </div>

                <label htmlFor="auth-reg-confirm" className="text-xs font-medium text-textMuted mb-2">
                  {t('auth.confirmPassword', 'повторите пароль')}
                </label>
                <div className="relative">
                  <input
                    id="auth-reg-confirm"
                    ref={confirmInputRef}
                    type={showPassword ? 'text' : 'password'}
                    autoComplete="new-password"
                    value={confirmPassword}
                    onChange={e => handleConfirmPasswordChange(e.target.value)}
                    onBlur={() => setConfirmTouched(true)}
                    onKeyDown={e => e.key === 'Enter' && void submitRegisterStep1()}
                    disabled={busy}
                    maxLength={25}
                    placeholder={t('auth.confirmPasswordPlaceholder', 'повторите пароль')}
                    aria-invalid={fieldError === 'confirm'}
                    className={`w-full h-12 glass-field text-white placeholder:text-textMuted/70 rounded-xl px-3 pr-10 outline-none disabled:opacity-60 disabled:cursor-not-allowed transition-colors duration-150 ${confirmFieldStateClass}`}
                  />
                  <div className="pointer-events-none absolute right-3 top-1/2 -translate-y-1/2 flex items-center justify-center">
                    {passwordsMatch && (
                      <Check weight="bold" size={16} className="text-success" aria-hidden="true" />
                    )}
                    {passwordsMismatch && confirmTouched && (
                      <X weight="bold" size={16} className="text-[rgb(var(--z-danger-text))]" aria-hidden="true" />
                    )}
                  </div>
                </div>

                <div className="min-h-[20px] mt-1.5 mb-4">
                  {passwordsMismatch && confirmTouched ? (
                    <span className="text-xs text-[rgb(var(--z-danger-text))] font-medium">
                      {t('auth.passwordsMismatch', 'пароли не совпадают')}
                    </span>
                  ) : passwordsMatch ? (
                    <span className="text-xs text-success font-medium">
                      {t('auth.passwordsMatch', 'пароли совпадают')}
                    </span>
                  ) : null}
                </div>

                {error && (
                  <p
                    ref={errorRef}
                    role="alert"
                    className="text-[rgb(var(--z-danger-text))] text-sm font-medium text-center mb-4"
                  >
                    {error}
                  </p>
                )}

                <button
                  type="button"
                  onClick={() => void submitRegisterStep1()}
                  disabled={registerStep1Blocked}
                  className="w-full h-12 bg-primary/90 hover:bg-primaryHover active:bg-primaryActive text-white font-medium rounded-xl disabled:opacity-45 disabled:cursor-not-allowed active:scale-[0.98] transition-colors duration-150"
                >
                  {isVerifyingLogin
                    ? t('auth.checking', 'проверка...')
                    : t('auth.continue', 'продолжить')}
                </button>
              </div>
            )}

            {authStep === 'setup' && (
              <div className="flex flex-col">
                <div className="flex flex-col items-center mb-6">
                  <div className="relative mb-4">
                    <label
                      title={t('auth.uploadAvatar', 'загрузить аватар')}
                      className="w-[88px] h-[88px] rounded-full flex items-center justify-center cursor-pointer relative overflow-hidden group shadow-[inset_0_0_0_1px_var(--z-hair-top)]"
                    >
                      {avatarBase64 ? (
                        <AvatarImg src={avatarBase64} size={88} bgColor={avatarColor} />
                      ) : (
                        <div
                          className="w-full h-full rounded-full flex items-center justify-center transition-colors duration-200"
                          style={{ backgroundColor: avatarColor }}
                        >
                          <Camera weight="regular" size={28} className="text-white" aria-hidden="true" />
                        </div>
                      )}
                      <div className="absolute inset-0 bg-black/45 opacity-0 group-hover:opacity-100 transition-opacity duration-150 flex items-center justify-center">
                        <Camera weight="regular" size={24} className="text-white" aria-hidden="true" />
                      </div>
                      <input
                        type="file"
                        accept="image/*"
                        className="hidden"
                        onChange={onAvatarFileChange}
                      />
                    </label>
                    {avatarBase64 && (
                      <button
                        type="button"
                        onClick={() => setAvatarBase64(null)}
                        title={t('auth.removeAvatar', 'убрать аватар')}
                        aria-label={t('auth.removeAvatar', 'убрать аватар')}
                        className="absolute -top-0.5 -right-0.5 w-6 h-6 rounded-full bg-surface hover:bg-danger text-white shadow-[inset_0_0_0_1px_var(--z-hair-top)] flex items-center justify-center transition-colors duration-150"
                      >
                        <X weight="bold" size={12} aria-hidden="true" />
                      </button>
                    )}
                  </div>

                  <div
                    role="radiogroup"
                    aria-label={t('auth.avatarColor', 'цвет профиля')}
                    className="flex items-center gap-3"
                  >
                    {AVATAR_SWATCHES.map(color => {
                      const selected = avatarColor.toLowerCase() === color.toLowerCase();
                      return (
                        <button
                          key={color}
                          type="button"
                          role="radio"
                          aria-checked={selected}
                          onClick={() => setAvatarColor(color)}
                          className={`w-5 h-5 rounded-full transition-opacity duration-150 ${
                            selected
                              ? 'ring-2 ring-white ring-offset-2 ring-offset-panelBg'
                              : 'opacity-70 hover:opacity-100'
                          }`}
                          style={{ backgroundColor: color }}
                        />
                      );
                    })}
                  </div>
                </div>

                <div className="flex items-center justify-between mb-2">
                  <label htmlFor="auth-display-name" className="text-xs font-medium text-textMuted">
                    {t('auth.displayName')}
                  </label>
                  <span className="text-xs text-textMuted/80 tabular-nums">
                    {displayName.length}/20
                  </span>
                </div>
                <input
                  id="auth-display-name"
                  ref={displayNameInputRef}
                  type="text"
                  value={displayName}
                  onChange={e => {
                    setDisplayNameDirty(true);
                    setDisplayName(e.target.value);
                    if (fieldError === 'displayName') setFieldError(null);
                    if (error) setError('');
                  }}
                  disabled={busy}
                  onKeyDown={e => e.key === 'Enter' && void submitRegisterStep2()}
                  maxLength={20}
                  placeholder={t('auth.max20chars')}
                  aria-invalid={fieldError === 'displayName'}
                  className={`h-12 glass-field text-white placeholder:text-textMuted/70 rounded-xl px-3 mb-4 outline-none disabled:opacity-60 disabled:cursor-not-allowed transition-colors duration-150 ${
                    fieldError === 'displayName' ? 'glass-field-danger' : 'focus:ring-2 focus:ring-primary'
                  }`}
                />

                <label htmlFor="auth-captcha" className="text-xs font-medium text-textMuted mb-2">
                  {t('auth.captcha')}
                </label>
                <div className="flex gap-2 items-center mb-6 w-full">
                  <input
                    id="auth-captcha"
                    type="text"
                    value={captchaAnswer}
                    onChange={e => {
                      setCaptchaAnswer(e.target.value.toUpperCase());
                      if (fieldError === 'captcha') setFieldError(null);
                      if (error) setError('');
                    }}
                    disabled={busy}
                    maxLength={8}
                    placeholder={t('auth.captchaPlaceholder')}
                    onKeyDown={e => e.key === 'Enter' && void submitRegisterStep2()}
                    aria-invalid={fieldError === 'captcha'}
                    className={`glass-field flex-1 min-w-0 text-white placeholder:text-textMuted/70 placeholder:normal-case placeholder:tracking-normal placeholder:font-sans placeholder:font-normal rounded-xl h-12 px-3 outline-none tracking-widest text-center font-mono font-semibold text-base disabled:opacity-60 disabled:cursor-not-allowed transition-colors duration-150 ${
                      fieldError === 'captcha' ? 'glass-field-danger' : 'focus:ring-2 focus:ring-primary'
                    }`}
                  />
                  <button
                    type="button"
                    onClick={!isCaptchaLoading && !busy ? fetchCaptcha : undefined}
                    disabled={isCaptchaLoading || busy}
                    title={t('auth.refreshCaptcha')}
                    aria-label={t('auth.refreshCaptcha')}
                    className="w-[154px] h-12 px-2.5 rounded-xl bg-surface/60 hover:bg-surfaceHover/80 shadow-[inset_0_0_0_1px_var(--z-hair)] flex items-center justify-between cursor-pointer select-none active:scale-[0.98] transition-colors duration-150 shrink-0 group disabled:opacity-60 disabled:cursor-not-allowed"
                  >
                    <div className="w-[112px] h-9 flex items-center justify-center shrink-0 overflow-hidden">
                      {captchaData?.imageBase64 ? (
                        <img
                          src={captchaData.imageBase64}
                          alt={t('auth.captcha')}
                          className={`h-9 w-[112px] object-contain pointer-events-none select-none transition-opacity duration-150 ${
                            isCaptchaLoading ? 'opacity-30' : 'opacity-100'
                          }`}
                        />
                      ) : isCaptchaLoading ? (
                        <div className="w-4 h-4 border-2 border-primary border-t-transparent rounded-full animate-spin" />
                      ) : (
                        <span className="text-xs text-textMuted px-1">
                          {t('validation.connectError')}
                        </span>
                      )}
                    </div>
                    <ArrowsClockwise
                      weight="regular"
                      size={16}
                      aria-hidden="true"
                      className={`text-textMuted group-hover:text-white transition-colors duration-150 shrink-0 ${
                        isCaptchaLoading ? 'animate-spin text-primary' : ''
                      }`}
                    />
                  </button>
                </div>

                {error && (
                  <p
                    ref={errorRef}
                    role="alert"
                    className="text-[rgb(var(--z-danger-text))] text-sm font-medium text-center mb-4"
                  >
                    {error}
                  </p>
                )}

                <button
                  type="button"
                  onClick={() => void submitRegisterStep2()}
                  disabled={busy}
                  className="w-full h-12 bg-primary/90 hover:bg-primaryHover active:bg-primaryActive text-white font-medium rounded-xl disabled:opacity-50 disabled:cursor-not-allowed active:scale-[0.98] transition-colors duration-150"
                >
                  {isLoading
                    ? t('auth.creating')
                    : t('auth.createAccount', 'создать аккаунт')}
                </button>
              </div>
            )}
          </div>
        </div>
        {renderCropper()}
      </div>
    </div>
  );
};
