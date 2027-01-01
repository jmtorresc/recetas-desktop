#!/usr/bin/env python3
"""Genera el sonido de los temporizadores, data/resources/timer.wav: tres campanadas y una pausa, para
repetirlo hasta que alguien lo atienda. Ni GTK ni el runtime de GNOME traen uno.

  build-aux/sound.py
"""
import math
import wave
from array import array
from pathlib import Path

RATE = 16000
SECONDS = 2.4
# Cuándo empieza cada campanada y su nota: la5, do#6 y mi6
STRIKES = [(0.0, 880.0), (0.22, 1108.7), (0.44, 1318.5)]
# Los armónicos de una campana pequeña, con su volumen y lo deprisa que se apagan
PARTIALS = [(1.0, 0.60, 4.0), (2.0, 0.25, 6.0), (2.76, 0.15, 9.0), (5.4, 0.05, 14.0)]


def sample(time: float) -> float:
    value = 0.0
    for start, note in STRIKES:
        elapsed = time - start
        if elapsed >= 0:
            attack = min(elapsed / 0.004, 1.0)
            value += attack * sum(
                volume * math.exp(-decay * elapsed) * math.sin(2 * math.pi * note * ratio * elapsed)
                for ratio, volume, decay in PARTIALS
            )
    # Al volver a empezar no puede dar un chasquido
    return value * min((SECONDS - time) / 0.05, 1.0)


samples = [sample(index / RATE) for index in range(int(RATE * SECONDS))]
peak = max(map(abs, samples))
target = Path(__file__).resolve().parent.parent / "data/resources/timer.wav"
with wave.open(str(target), "wb") as sound:
    sound.setnchannels(1)
    sound.setsampwidth(2)
    sound.setframerate(RATE)
    sound.writeframes(array("h", (round(value / peak * 0.85 * 32767) for value in samples)).tobytes())
print(f"{target.name}: {target.stat().st_size / 1024:.0f} KiB")
