import type { UpdateCheckResult, UpdateSnapshot } from '../global';

type Transport = <T>(command: string, args: Record<string, unknown>) => Promise<T>;

export class PrivateUpdateClient {
  private readonly invoke: Transport;
  private readonly command: string;
  private disposed = false;

  constructor(invoke: Transport, command = 'private_update_action') { this.invoke = invoke; this.command = command; }

  private async action<T>(request: Record<string, unknown>): Promise<T> {
    if (this.disposed) throw new Error('private-update-client-retired');
    const result = await this.invoke<T>(this.command, { request });
    if (this.disposed) throw new Error('private-update-client-retired');
    return result;
  }

  dispose(): void { this.disposed = true; }

  check(): Promise<UpdateCheckResult> { return this.action({ kind: 'check' }); }
  snapshot(): Promise<UpdateSnapshot> { return this.action({ kind: 'snapshot' }); }
  cancel(): Promise<boolean> { return this.action({ kind: 'cancel' }); }
  install(): Promise<{ success: boolean; error?: string }> { return this.action({ kind: 'install' }); }

  download(url: string, version: string): Promise<{ success: boolean; error?: string }> {
    const standard = this.command === 'standard_update_action';
    const legacyHybrid = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)-beta\.hybrid\.[1-9]\d*$/.test(version);
    const releaseHybrid = /^([4-9]|[1-9]\d+)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-beta\.[1-9]\d*)?$/.test(version);
    const valid = standard
      ? (legacyHybrid && url === `https://github.com/vnkdevelop/zabor-desktop/releases/download/v${version}/ZABOR-Hybrid-Setup-${version}-x64.exe`)
        || (releaseHybrid && url === `https://github.com/vnkdevelop/zabor-desktop/releases/download/v${version}/ZABOR-Setup-${version}-x64.exe`)
      : url === 'private-native:verified-installer' && /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)-private\.[1-9]\d*$/.test(version);
    if (!valid) {
      return Promise.reject(new Error('private-update-renderer-url-or-version-rejected'));
    }
    return this.action({ kind: 'download', version });
  }
}
