// The player worker owns admission, signaling and range requests. The page owns WebRTC.
const peers = new Map<Worker, Set<() => void>>();

export function stopWorker(worker?: Worker) {
  if (!worker) return;
  peers.get(worker)?.forEach(close => close());
  peers.delete(worker);
  worker.terminate();
}

export async function connectPeer(worker: Worker, port: MessagePort, offer: string | undefined, stun: string) {
  const active = peers.get(worker) ?? new Set<() => void>();
  peers.set(worker, active);
  let pc: RTCPeerConnection | undefined;
  const close = () => {
    if (!active.delete(close)) return;
    port.postMessage(null);
    port.close();
    pc?.close();
  };
  active.add(close);
  try {
    const rtc = new RTCPeerConnection({ iceServers: stun ? [{ urls: stun }] : [] });
    pc = rtc;
    const channel = rtc.createDataChannel("nori", { negotiated: true, id: 0 });
    channel.binaryType = "arraybuffer";
    channel.onclose = channel.onerror = close;
    channel.onopen = () => port.postMessage(true);
    channel.onmessage = ({ data }) => {
      if (!(data instanceof ArrayBuffer) || !data.byteLength || data.byteLength > 16384) return close();
      port.postMessage(new Uint8Array(data), [data]);
    };
    port.onmessage = async ({ data }) => {
      try {
        if (typeof data === "string") await rtc.setRemoteDescription({ type: "answer", sdp: data });
        else if (data instanceof Uint8Array && channel.bufferedAmount <= 524288) {
          for (let i = 0; i < data.length; i += 16384) channel.send(data.slice(i, i + 16384));
        } else close();
      } catch { close(); }
    };
    if (offer) await rtc.setRemoteDescription({ type: "offer", sdp: offer });
    await rtc.setLocalDescription(offer ? await rtc.createAnswer() : await rtc.createOffer());
    if (rtc.iceGatheringState !== "complete") {
      await new Promise<void>(resolve => {
        const timer = setTimeout(resolve, 2000);
        rtc.onicegatheringstatechange = () => {
          if (rtc.iceGatheringState === "complete") {
            clearTimeout(timer);
            resolve();
          }
        };
      });
    }
    if (active.has(close)) port.postMessage(rtc.localDescription?.sdp);
  } catch { close(); }
}
