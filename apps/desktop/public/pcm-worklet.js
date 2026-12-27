// The capture worklet: posts each block of microphone samples (mixed to mono) to the page, which
// resamples them to 16 kHz PCM16 (src/sessions/capture.ts). A same-origin file, so the app's
// `script-src 'self'` covers it.
class PcmCapture extends AudioWorkletProcessor {
  process(inputs) {
    const channels = inputs[0];
    if (channels && channels.length > 0) {
      const mono = new Float32Array(channels[0].length);
      for (const channel of channels) {
        for (let i = 0; i < mono.length; i++) mono[i] += channel[i] / channels.length;
      }
      this.port.postMessage(mono, [mono.buffer]);
    }
    return true;
  }
}
registerProcessor("pcm-capture", PcmCapture);
