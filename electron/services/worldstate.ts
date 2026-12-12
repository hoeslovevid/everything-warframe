import dns from 'node:dns'
import { fetchWorldstate as fetchSharedWorldstate } from '../../shared/worldstate'
import { getArbitrationInfo } from './arbitration'

export { hasExpiredWorldstate, nextWorldstateExpiryMs } from '../../shared/worldstate'

// Some Windows networks hang on broken IPv6 before falling back to IPv4.
try {
  dns.setDefaultResultOrder('ipv4first')
} catch {
  // Older Node versions use their default result order.
}

export function fetchWorldstate() {
  return fetchSharedWorldstate({
    userAgent: 'EverythingWarframe/worldstate',
    communityArbitration: getArbitrationInfo(8).catch(() => null),
  })
}
