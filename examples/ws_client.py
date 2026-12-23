"""Clean a 16-bit mono WAV file through quelld as if it were a live call.

    pip install websockets
    python ws_client.py noisy.wav clean.wav [ws://127.0.0.1:8080/v1/stream]

The output trails the input by the delay of the engine: 20 ms, or 10 ms if
the server uses the statistical model.
"""
import asyncio, json, sys, wave
import websockets

async def main(src, dst, url="ws://127.0.0.1:8080/v1/stream"):
    wav = wave.open(src, "rb")
    assert wav.getsampwidth() == 2 and wav.getnchannels() == 1, "16-bit mono only"
    rate = wav.getframerate()
    out = wave.open(dst, "wb")
    out.setparams(wav.getparams())
    async with websockets.connect(f"{url}{'&' if '?' in url else '?'}sample_rate={rate}&vad=1000") as ws:
        print(await ws.recv())                       # {"type":"ready",...}

        async def receive():
            async for message in ws:
                if isinstance(message, bytes):
                    out.writeframes(message)         # cleaned audio
                else:
                    print(message)                   # vad and finished events

        receiver = asyncio.create_task(receive())
        while chunk := wav.readframes(rate // 50):   # 20 ms at a time
            await ws.send(chunk)
            await asyncio.sleep(0.02)                # the pace of a live source
        await ws.send(json.dumps({"type": "finish"}))
        await receiver
    out.close()

asyncio.run(main(*sys.argv[1:4]))
