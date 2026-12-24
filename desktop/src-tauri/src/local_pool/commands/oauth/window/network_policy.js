// The sign-in form needs neither peer connections nor datagram transports.
// This limits document capabilities; it is not a process network sandbox.
(() => {
  for (const name of ["RTCPeerConnection", "webkitRTCPeerConnection", "mozRTCPeerConnection", "WebTransport"]) {
    if (name in globalThis) {
      Object.defineProperty(globalThis, name, { value: undefined, writable: false, configurable: false });
    }
  }
})();
