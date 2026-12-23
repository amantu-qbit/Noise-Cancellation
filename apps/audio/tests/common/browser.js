// Does what the page of a call does: lists the microphones and records from ours, first as it is,
// then with the processing that browsers do by themselves. Prints what it has found as JSON.
const { chromium } = require("playwright");

const call = async () => {
  const media = navigator.mediaDevices;
  // Browsers tell no names before the person has allowed the use of a microphone.
  (await media.getUserMedia({ audio: true })).getTracks().forEach((track) => track.stop());
  const devices = (await media.enumerateDevices()).filter(({ kind }) => kind === "audioinput");
  const { deviceId } = devices.find(({ label }) => label === "Quell Microphone") ?? {};

  // The loudest and the quietest moment of five seconds, in decibels.
  const listen = async (processing) => {
    const audio = { deviceId: { exact: deviceId }, ...processing };
    const stream = await media.getUserMedia({ audio });
    const context = new AudioContext();
    const analyser = new AnalyserNode(context, { fftSize: 4096 });
    new MediaStreamAudioSourceNode(context, { mediaStream: stream }).connect(analyser);
    const samples = new Float32Array(analyser.fftSize);
    const levels = [];
    for (const end = performance.now() + 5000; performance.now() < end; ) {
      await new Promise((next) => setTimeout(next, 80));
      analyser.getFloatTimeDomainData(samples);
      const power = samples.reduce((sum, sample) => sum + sample * sample, 0) / samples.length;
      levels.push(10 * Math.log10(power + 1e-12));
    }
    stream.getTracks().forEach((track) => track.stop());
    return [Math.max(...levels), Math.min(...levels)];
  };
  const off = { echoCancellation: false, noiseSuppression: false, autoGainControl: false };
  return {
    names: devices.map(({ label }) => label),
    levels: deviceId ? [await listen(off), await listen({})] : [],
  };
};

(async () => {
  // Somebody has allowed it.
  const browser = await chromium.launch({ args: ["--use-fake-ui-for-media-stream"] });
  const tab = await browser.newPage();
  await tab.route("**/*", (route) => route.fulfill({ contentType: "text/html", body: "" }));
  await tab.goto("http://localhost/");
  console.log(JSON.stringify(await tab.evaluate(call)));
  await browser.close();
})();
