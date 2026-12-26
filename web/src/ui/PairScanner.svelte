<script lang="ts">
  import { W } from "../words";

  let { paused, busy, found, resume }: { paused: boolean; busy: boolean; found: (code: string) => void; resume: () => void } = $props();

  // Only ask for a camera if the browser can read QR codes locally.
  type Detector = {
    getSupportedFormats(): Promise<string[]>;
    new (options: { formats: string[] }): { detect(video: HTMLVideoElement): Promise<{ rawValue: string }[]> };
  };
  const BarcodeDetector = (window as Window & { BarcodeDetector?: Detector }).BarcodeDetector;
  let reader = $state.raw<InstanceType<Detector>>();
  let denied = $state(false);
  let hidden = $state(document.hidden);
  let last = "";
  if (BarcodeDetector && navigator.mediaDevices && "requestVideoFrameCallback" in HTMLVideoElement.prototype) {
    BarcodeDetector.getSupportedFormats?.().then((formats) => {
      if (formats.includes("qr_code")) reader = new BarcodeDetector({ formats: ["qr_code"] });
    }).catch(() => { /* Manual entry stays available without a decoder. */ });
  }

  function scan(video: HTMLVideoElement, decoder: InstanceType<Detector>) {
    let closed = false;
    let stream: MediaStream | undefined;
    function stop() {
      closed = true;
      stream?.getTracks().forEach((track) => track.stop());
      video.srcObject = null;
    }
    function failed(error: unknown) {
      if (closed) return;
      stop();
      denied = error instanceof DOMException && error.name === "NotAllowedError";
      reader = undefined;
    }
    async function read() {
      try {
        const [code] = await decoder.detect(video);
        if (closed) return;
        if (code?.rawValue && code.rawValue !== last) {
          last = code.rawValue;
          found(last);
        }
        video.requestVideoFrameCallback(read);
      } catch (error) {
        failed(error);
      }
    }
    async function start() {
      stream = await navigator.mediaDevices.getUserMedia({ video: { facingMode: "environment" } });
      if (closed) return stop();
      stream.getVideoTracks()[0]?.addEventListener("ended", failed, { once: true });
      video.srcObject = stream;
      await video.play();
      if (!closed) video.requestVideoFrameCallback(read);
    }
    void start().catch(failed);
    return { destroy: stop };
  }
</script>

<svelte:document onvisibilitychange={() => (hidden = document.hidden)} />
{#if reader && !busy}
  <div class="scanner">
    {#if paused}
      <button type="button" class="text-action" onclick={resume}>{W.syncScan}</button>
    {:else if !hidden}
      <video use:scan={reader} muted playsinline aria-label={W.syncScanHint}></video>
    {/if}
  </div>
{:else if denied}
  <p>{W.syncCameraDenied}</p>
{/if}

<style>
  .scanner {
    align-self: center;
    display: grid;
    place-items: center;
    width: min(220px, 70vw);
    aspect-ratio: 1;
    border-radius: var(--r-card);
    background: var(--surface);
    overflow: hidden;
  }
  video {
    width: 100%;
    aspect-ratio: 1;
    object-fit: cover;
  }
  p {
    margin: 0;
    color: var(--ink2);
    font-size: 13px;
  }
</style>
