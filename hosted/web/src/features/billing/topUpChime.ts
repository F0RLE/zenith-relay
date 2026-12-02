export async function playTopUpChime() {
  if (document.hidden || typeof AudioContext === "undefined") return;
  let audio: AudioContext;
  try { audio = new AudioContext(); }
  catch { return; }

  const close = () => {
    if (audio.state !== "closed") void audio.close().catch(() => {});
  };
  const startup = window.setTimeout(close, 350);
  try {
    if (audio.state !== "running") await audio.resume();
    if (audio.state !== "running" || document.hidden) { close(); return; }

    const start = audio.currentTime + 0.15;
    const pitches = [523.25, 783.99];
    pitches.forEach((pitch, index) => {
      const tone = audio.createOscillator();
      const volume = audio.createGain();
      const at = start + index * 0.09;
      tone.frequency.value = pitch;
      volume.gain.setValueAtTime(0.0001, at);
      volume.gain.linearRampToValueAtTime(index === 0 ? 0.045 : 0.035, at + 0.016);
      volume.gain.exponentialRampToValueAtTime(0.0001, at + 0.22);
      tone.connect(volume).connect(audio.destination);
      if (index === pitches.length - 1) tone.onended = close;
      tone.start(at);
      tone.stop(at + 0.23);
    });
  } catch { close(); }
  finally { window.clearTimeout(startup); }
}
