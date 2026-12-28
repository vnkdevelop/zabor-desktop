import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import vm from 'node:vm';
import ts from 'typescript';
import { verifyProductionFrontend } from '../scripts/hybrid/hybrid-package.mjs';

const read = file => fs.readFileSync(new URL(`../${file}`, import.meta.url), 'utf8');

function compileTs(file) {
  return ts.transpileModule(read(file), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 }
  }).outputText;
}

function createStore(initial = {}) {
  let state = {
    currentUser: null,
    channels: [],
    friends: [],
    friendRequests: [],
    channelInvites: [],
    channelUsersMap: {},
    voiceUsers: [],
    currentChannelId: null,
    currentCallUser: null,
    incomingCall: null,
    incomingChannelInvite: null,
    callStatus: 'idle',
    isJoiningChannel: false,
    webrtcConnections: {},
    selectedProfileUser: null,
    achievementToast: null,
    achievementsViewUserId: null,
    modals: { incomingCall: false, incomingChannelInvite: false, achievements: false },
    setIsJoiningChannel(value) { state = { ...state, isJoiningChannel: value }; },
    setSystemToast(value) { state = { ...state, systemToast: value }; },
    setIncomingChannelInvite(value) { state = { ...state, incomingChannelInvite: value }; },
    setModal(name, open) { state = { ...state, modals: { ...state.modals, [name]: open } }; },
    setAchievementToast(value) { state = { ...state, achievementToast: value }; },
    closeProfileOnly() { state = { ...state, modals: { ...state.modals, profile: false } }; },
    logout() { state = { ...state, currentUser: null }; },
    ...initial
  };
  const listeners = new Set();
  const notify = () => { for (const listener of listeners) listener(state); };
  return {
    getState: () => state,
    setState: partial => { state = { ...state, ...(typeof partial === 'function' ? partial(state) : partial) }; notify(); },
    subscribe: listener => { listeners.add(listener); return () => listeners.delete(listener); }
  };
}

function loadHybridSignalr() {
  const audioLog = [];
  const audioInstances = new Map();
  class FakeAudio {
    constructor(src) {
      this.src = src;
      this.volume = 1;
      this.currentTime = 0;
      this.paused = true;
      this.loop = false;
      audioInstances.set(src, this);
    }
    play() {
      this.paused = false;
      audioLog.push({ op: 'play', src: this.src, volume: this.volume, loop: this.loop });
      return Promise.resolve();
    }
    pause() {
      this.paused = true;
      audioLog.push({ op: 'pause', src: this.src });
    }
  }

  const appStore = createStore();
  let speaking = {};
  const speakingStore = {
    getState: () => ({ speaking, setSpeaking: (id, value) => { speaking[id] = value; } }),
    setState: partial => { if (partial.speaking) speaking = { ...partial.speaking }; }
  };
  const hiddenCache = new Map();
  const polls = [];
  const voiceHandlers = [];
  let currentChannel = null;
  let currentCall = null;

  const accountClientExports = {};
  const achievementClientExports = {};
  vm.runInNewContext(compileTs('src/renderer/src/hybrid/achievement-client.ts'), { exports: achievementClientExports, TextEncoder });
  vm.runInNewContext(compileTs('src/renderer/src/hybrid/account-client.ts'), {
    exports: accountClientExports,
    require: name => {
      assert.equal(name, './achievement-client');
      return achievementClientExports;
    }
  });

  const protoExports = {};
  vm.runInNewContext(compileTs('src/renderer/src/hybrid/prototype.ts'), {
    exports: protoExports,
    require: name => name === '../i18n' ? { default: { t: k => k, addResourceBundle: () => {} } } : { useAppStore: appStore }
  });

  const audioPrefsExports = {};
  vm.runInNewContext(compileTs('src/renderer/src/hybrid/audio-preferences.ts'), {
    exports: audioPrefsExports,
    require: name => name === './account-client' ? accountClientExports : protoExports
  });

  const signalrExports = {};
  const timers = [];
  const platform = {
    invoke: async (command, args) => {
      if (command === 'account_events') {
        return await new Promise((resolve, reject) => polls.push({ resolve, reject }));
      }
      if (command === 'account_logout') return { closed: true };
      if (command === 'account_action') {
        const kind = args.request.kind;
        if (kind === 'connect') return { generation: 1, eventSequence: 0, result: { kind: 'connected' } };
        if (kind === 'login') {
          const owner = {
            id: 'owner', username: 'owner', displayName: 'Owner', avatarBase64: null, avatarColor: '#C81E70',
            isOnline: true, isMuted: false, isDeafened: false, isServerMuted: false, isServerDeafened: false,
            isSpeaking: false, currentChannelId: null, currentCallUserId: null, isStreaming: false, streamQuality: null, allowRemoteControl: false
          };
          return {
            generation: 1, eventSequence: 1,
            result: {
              kind: 'signed-in',
              data: {
                user: owner,
                channels: [{ id: 'ch1', name: 'Channel 1', ownerId: 'owner' }, { id: 'ch2', name: 'Channel 2', ownerId: 'owner' }],
                friends: [{ ...owner, id: 'peer1', username: 'peer1', displayName: 'Peer 1' }],
                requests: [], invites: [], joke: '', channelUsers: {}, callUser: null
              }
            }
          };
        }
        if (kind === 'voice') {
          const handler = voiceHandlers.shift();
          return await handler(args.request.action);
        }
        if (kind === 'leave-voice') {
          currentChannel = null;
          currentCall = null;
          return {
            generation: 1, eventSequence: 50,
            result: {
              kind: 'voice-left', channelHintSent: false, streamHintSent: false,
              state: { channelId: null, callId: null, users: [], accepted: false, incoming: null, peers: [] }
            }
          };
        }
      }
      throw new Error('unexpected-command:' + command);
    }
  };

  vm.runInNewContext(compileTs('src/renderer/src/hybrid/signalr.ts'), {
    exports: signalrExports,
    Audio: FakeAudio,
    setTimeout: (fn, ms) => { const id = { fn, ms }; timers.push(id); return id; },
    clearTimeout: id => { const idx = timers.indexOf(id); if (idx >= 0) timers.splice(idx, 1); },
    require: name => {
      if (name === './prototype') return protoExports;
      if (name === './account-client') return accountClientExports;
      if (name === './platform') return platform;
      if (name === '../store/useAppStore') return { useAppStore: appStore };
      if (name === '../store/useSpeakingStore') return { useSpeakingStore: speakingStore };
      if (name === '../i18n') return { default: { t: k => k, addResourceBundle: () => {} } };
      if (name === './audio-preferences') return audioPrefsExports;
      if (name === './audio') return { audioClient: () => ({}) };
      if (name === './achievement-client') return achievementClientExports;
      if (name === './achievement-cache') return {
        presentHiddenAchievements: () => {},
        cacheNativeHiddenAchievement: def => hiddenCache.set(def.id, def)
      };
      if (name === './startup-presentation') return { startStartupPresentation: () => () => {} };
      if (name === './chatPeer') return { installNativeChat: () => () => {} };
      if (name === './stream-adapter') return { clearNativeLocalStream: () => {}, confirmNativeCapture: async () => false, stopNativeCapture: async () => {} };
      if (name === '../assets/sounds/call.mp3') return { default: 'sound:call' };
      if (name === '../assets/sounds/join.mp3') return { default: 'sound:join' };
      if (name === '../assets/sounds/leave.mp3') return { default: 'sound:leave' };
      if (name === '../assets/sounds/achievement.mp3') return { default: 'sound:achievement' };
      throw new Error('unexpected-require:' + name);
    }
  });

  return {
    signalr: signalrExports,
    appStore,
    audioLog,
    audioInstances,
    polls,
    voiceHandlers,
    hiddenCache,
    timers,
    accountClientExports
  };
}

test('hybrid configuration allows WebView2 media playback, autoplay, and inline sound assets', () => {
  const conf = JSON.parse(read('src-tauri/tauri.conf.json'));
  assert.match(conf.app.security.csp, /media-src 'self' data: blob:/);
  const main = read('src-tauri/src/main.rs');
  assert.match(main, /additional_browser_args\("--autoplay-policy=no-user-gesture-required"\)/);
  const vite = read('vite.hybrid.config.ts');
  assert.match(vite, /assetsInlineLimit:\s*1024\s*\*\s*1024/);
  const distDir = path.resolve(new URL('../dist/hybrid-standard', import.meta.url).pathname.replace(/^\/(\w:)/, '$1'));
  if (fs.existsSync(distDir)) {
    const files = verifyProductionFrontend(distDir);
    const js = files.filter(file => file.path.endsWith('.js')).map(file => fs.readFileSync(path.join(distDir, file.path), 'utf8')).join('\n');
    assert.match(js, /data:audio\/mpeg;base64,/);
  }
});

test('hybrid signalr presents optimistic calls, ignores duplicate accepts and rolls back rejected answers', async () => {
  const h = loadHybridSignalr();
  const uninstall = h.signalr.installNativeAccount();
  try {
    assert.equal(await h.signalr.signalRService.connect(), true);
    assert.equal(await h.signalr.signalRService.login('owner', 'pw'), 'ok');
    const peer1 = h.appStore.getState().friends[0];
    let resolveCall;
    h.voiceHandlers.push(() => new Promise(resolve => { resolveCall = resolve; }));
    const pendingCall = h.signalr.signalRService.startCall('peer1');
    assert.equal(h.appStore.getState().callStatus, 'calling');
    assert.equal(h.appStore.getState().currentCallUser.id, 'peer1');
    assert.equal(h.appStore.getState().voiceUsers.length, 0);
    assert.equal(h.appStore.getState().modals.profile, false);
    assert.equal(h.audioInstances.get('sound:call').loop, true);
    resolveCall({
      generation: 1, eventSequence: 1,
      result: {
        kind: 'voice',
        result: { kind: 'calling', id: 'peer1' },
        state: { channelId: null, callId: 'peer1', users: [peer1], accepted: false, incoming: null, peers: [] }
      }
    });
    assert.equal(await pendingCall, true);
    h.polls[0].resolve({
      generation: 1,
      events: [{
        sequence: 2,
        event: {
          kind: 'voice',
          state: { channelId: null, callId: null, users: [], accepted: false, incoming: { id: 'peer1', name: 'Peer 1' }, peers: [] }
        }
      }]
    });
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(h.appStore.getState().modals.incomingCall, true);
    h.audioLog.splice(0);
    let resolveAnswer;
    let answerCalls = 0;
    h.voiceHandlers.push(() => { answerCalls++; return new Promise(resolve => { resolveAnswer = resolve; }); });
    const pendingAccept = h.signalr.signalRService.acceptCall('peer1');
    assert.equal(h.appStore.getState().callStatus, 'connected');
    assert.equal(h.appStore.getState().currentCallUser.id, 'peer1');
    assert.equal(h.appStore.getState().incomingCall, null);
    assert.equal(h.appStore.getState().modals.incomingCall, false);
    assert.equal(h.audioInstances.get('sound:call').loop, false);
    assert.equal(await h.signalr.signalRService.acceptCall('peer1'), undefined);
    assert.equal(answerCalls, 1);
    resolveAnswer({
      generation: 1, eventSequence: 3,
      result: {
        kind: 'voice',
        result: { kind: 'rejected', reason: 'network' },
        state: { channelId: null, callId: null, users: [], accepted: false, incoming: null, peers: [] }
      }
    });
    await pendingAccept;
    assert.equal(h.appStore.getState().callStatus, 'idle');
    assert.equal(h.appStore.getState().currentCallUser, null);
    h.voiceHandlers.push(async () => ({
      generation: 1, eventSequence: 4,
      result: {
        kind: 'voice',
        result: { kind: 'rejected', reason: 'network' },
        state: { channelId: null, callId: null, users: [], accepted: false, incoming: null, peers: [] }
      }
    }));
    assert.equal(await h.signalr.signalRService.startCall('peer1'), false);
    assert.equal(h.appStore.getState().callStatus, 'idle');
    assert.equal(h.appStore.getState().currentCallUser, null);
    assert.equal(h.audioInstances.get('sound:call').loop, false);
  } finally {
    uninstall();
  }
});

test('hybrid signalr plays join, switch, leave, peer join/leave, call, channel call, and achievement sounds like original', async () => {
  const h = loadHybridSignalr();
  const uninstall = h.signalr.installNativeAccount();
  try {
    assert.equal(await h.signalr.signalRService.connect(), true);
    assert.equal(await h.signalr.signalRService.login('owner', 'pw'), 'ok');
    const owner = h.appStore.getState().currentUser;
    const peer1 = h.appStore.getState().friends[0];

    let confirmJoin;
    h.voiceHandlers.push(action => new Promise(resolve => { confirmJoin = () => resolve({
      generation: 1, eventSequence: 10,
      result: {
        kind: 'voice',
        result: { kind: 'joined', id: action.id, users: [owner, peer1] },
        state: { channelId: 'ch1', callId: null, users: [owner, peer1], accepted: false, incoming: null, peers: [] }
      }
    }); }));
    const pendingJoin = h.signalr.signalRService.joinChannel('ch1');
    assert.equal(h.appStore.getState().currentChannelId, 'ch1');
    assert.deepEqual(h.audioLog.splice(0), [{ op: 'play', src: 'sound:join', volume: 0.3, loop: false }]);
    confirmJoin();
    assert.equal(await pendingJoin, 'ok');
    assert.deepEqual(h.audioLog, []);

    h.polls[0].resolve({
      generation: 1,
      events: [{
        sequence: 11,
        event: {
          kind: 'snapshot',
          data: {
            user: owner,
            channels: h.appStore.getState().channels,
            friends: [peer1],
            requests: [], invites: [], joke: '',
            channelUsers: { ch1: [owner, peer1] },
            callUser: null
          }
        }
      }]
    });
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(h.audioLog, []);

    const peer2 = { ...peer1, id: 'peer2', username: 'peer2', displayName: 'Peer 2' };
    h.polls[1].resolve({
      generation: 1,
      events: [{
        sequence: 12,
        event: {
          kind: 'snapshot',
          data: {
            user: owner,
            channels: h.appStore.getState().channels,
            friends: [peer1, peer2],
            requests: [], invites: [], joke: '',
            channelUsers: { ch1: [owner, peer1, peer2] },
            callUser: null
          }
        }
      }]
    });
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(h.audioLog.splice(0), [{ op: 'play', src: 'sound:join', volume: 0.3, loop: false }]);

    h.polls[2].resolve({
      generation: 1,
      events: [{
        sequence: 13,
        event: {
          kind: 'snapshot',
          data: {
            user: owner,
            channels: h.appStore.getState().channels,
            friends: [peer1, peer2],
            requests: [], invites: [], joke: '',
            channelUsers: { ch1: [owner, peer1] },
            callUser: null
          }
        }
      }]
    });
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(h.audioLog.splice(0), [{ op: 'play', src: 'sound:leave', volume: 0.3, loop: false }]);

    h.voiceHandlers.push(async action => ({
      generation: 1, eventSequence: 20,
      result: {
        kind: 'voice',
        result: { kind: 'joined', id: action.id, users: [owner] },
        state: { channelId: 'ch2', callId: null, users: [owner], accepted: false, incoming: null, peers: [] }
      }
    }));
    assert.equal(await h.signalr.signalRService.switchChannel('ch2'), 'ok');
    assert.deepEqual(h.audioLog.splice(0), [
      { op: 'play', src: 'sound:leave', volume: 0.3, loop: false },
      { op: 'play', src: 'sound:join', volume: 0.3, loop: false }
    ]);

    await h.signalr.signalRService.leaveChannel();
    assert.deepEqual(h.audioLog.splice(0), [
      { op: 'play', src: 'sound:leave', volume: 0.3, loop: false }
    ]);

    h.voiceHandlers.push(async action => ({
      generation: 1, eventSequence: 51,
      result: {
        kind: 'voice',
        result: { kind: 'calling', id: action.id },
        state: { channelId: null, callId: 'peer1', users: [peer1], accepted: false, incoming: null, peers: [] }
      }
    }));
    assert.equal(await h.signalr.signalRService.startCall('peer1'), true);
    assert.equal(h.audioInstances.get('sound:call').loop, true);
    assert.deepEqual(h.audioLog.splice(0), [
      { op: 'play', src: 'sound:call', volume: 0.1, loop: false }
    ]);

    h.polls[3].resolve({
      generation: 1,
      events: [{
        sequence: 52,
        event: {
          kind: 'voice',
          state: { channelId: null, callId: 'peer1', users: [peer1], accepted: true, incoming: null, peers: [] }
        }
      }]
    });
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(h.audioInstances.get('sound:call').loop, false);
    assert.deepEqual(h.audioLog.splice(0), [
      { op: 'pause', src: 'sound:call' },
      { op: 'play', src: 'sound:join', volume: 0.3, loop: false }
    ]);

    h.polls[4].resolve({
      generation: 1,
      events: [{
        sequence: 53,
        event: {
          kind: 'voice',
          state: { channelId: null, callId: null, users: [], accepted: false, incoming: null, peers: [] }
        }
      }]
    });
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(h.audioLog.splice(0), [
      { op: 'pause', src: 'sound:call' },
      { op: 'play', src: 'sound:leave', volume: 0.3, loop: false }
    ]);

    h.polls[5].resolve({
      generation: 1,
      events: [{
        sequence: 54,
        event: {
          kind: 'voice',
          state: { channelId: null, callId: null, users: [], accepted: false, incoming: { id: 'peer1', name: 'Peer 1' }, peers: [] }
        }
      }]
    });
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(h.audioLog.splice(0), [
      { op: 'pause', src: 'sound:call' },
      { op: 'play', src: 'sound:call', volume: 0.3, loop: false }
    ]);

    h.voiceHandlers.push(async action => ({
      generation: 1, eventSequence: 55,
      result: {
        kind: 'voice',
        result: { kind: 'declined' },
        state: { channelId: null, callId: null, users: [], accepted: false, incoming: null, peers: [] }
      }
    }));
    await h.signalr.signalRService.declineCall('peer1');
    assert.deepEqual(h.audioLog.splice(0), [
      { op: 'pause', src: 'sound:call' },
      { op: 'pause', src: 'sound:call' }
    ]);

    h.polls[6].resolve({
      generation: 1,
      events: [{
        sequence: 56,
        event: {
          kind: 'incoming-channel-call',
          invite: { senderId: 'peer1', senderName: 'Peer 1', channelId: 'ch1', channelName: 'Channel 1' }
        }
      }]
    });
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(h.appStore.getState().modals.incomingChannelInvite, true);
    assert.deepEqual(h.audioLog.splice(0), [
      { op: 'pause', src: 'sound:call' },
      { op: 'play', src: 'sound:call', volume: 0.3, loop: false }
    ]);

    h.signalr.signalRService.stopRingtone();
    assert.deepEqual(h.audioLog.splice(0), [{ op: 'pause', src: 'sound:call' }]);

    h.polls[7].resolve({
      generation: 1,
      events: [{
        sequence: 57,
        event: {
          kind: 'achievement-unlocked',
          id: 'hidden_test',
          hiddenDef: {
            id: 'hidden_test', icon: '★', maxValue: 1, statKey: 'test',
            titleRu: 'тест', descriptionRu: 'тест', titleEn: 'test', descriptionEn: 'test', category: 'hidden'
          }
        }
      }]
    });
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(h.appStore.getState().achievementToast, 'hidden_test');
    assert.equal(h.hiddenCache.get('hidden_test').id, 'hidden_test');
    assert.deepEqual(h.audioLog.splice(0), [
      { op: 'play', src: 'sound:achievement', volume: 0.4, loop: false }
    ]);
  } finally {
    uninstall();
  }
});
