import type { DaemonUiState, TunnelState } from './types';

export function connectionState(state: DaemonUiState) {
  const hasSsh = Boolean(state.config.ssh.target.trim());
  const hasRelay = Boolean(state.config.relay?.enabled && state.config.relay.url.trim());
  const paused = state.config.paused;
  const relay = state.relay?.status;
  const relayActive = hasRelay && (!hasSsh || (relay?.state === 'up' && state.tunnel.state !== 'up'));
  const relayState = relay?.state;
  const tunnel: TunnelState = paused
    ? { state: 'off' }
    : relayActive
      ? {
          state: relayState === 'up' ? 'up' : relayState === 'error' || relayState === 'denied' ? 'retry' : 'connecting',
          message: relay?.message
        }
      : state.tunnel.state === 'off' && hasSsh
        ? { state: 'connecting' }
        : state.tunnel;
  return { hasSsh, hasRelay, paused, relayActive, tunnel };
}
