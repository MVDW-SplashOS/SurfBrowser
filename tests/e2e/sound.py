"""A sound server of the tests' own (PipeWire), that no speaker hangs on."""

import os
import subprocess
import tempfile
import time

from surf import until

GRAPH = """
context.properties = { core.daemon = true  core.name = pipewire-0  default.clock.rate = 48000 }
context.spa-libs = { audio.convert.* = audioconvert/libspa-audioconvert  support.* = support/libspa-support }
context.modules = [
  { name = libpipewire-module-protocol-native }  { name = libpipewire-module-client-node }
  { name = libpipewire-module-adapter }  { name = libpipewire-module-metadata }
  { name = libpipewire-module-spa-node-factory }  { name = libpipewire-module-link-factory }
  { name = libpipewire-module-session-manager flags = [ nofail ] }  { name = libpipewire-module-access }
]
context.objects = [
  { factory = spa-node-factory args = { factory.name = support.node.driver node.name = Dummy node.group = pipewire.dummy
    priority.driver = 20000 } }
  { factory = adapter args = { factory.name = support.null-audio-sink node.name = nowhere media.class = Audio/Sink
    audio.position = [ FL FR ] monitor.channel-volumes = true } }
]
"""
SESSION = """
wireplumber.profiles = { main = { hardware.audio = disabled hardware.bluetooth = disabled hardware.video-capture = disabled
  support.reserve-device = disabled  support.logind = disabled } }
"""


class Sound:
    def __init__(self, log="/dev/null"):
        self.folder = tempfile.mkdtemp(prefix="surf-sound-")
        config = os.path.join(self.folder, "config")
        os.makedirs(config + "/wireplumber/wireplumber.conf.d")
        with open(config + "/graph.conf", "w") as f:
            f.write(GRAPH)
        with open(config + "/wireplumber/wireplumber.conf.d/none.conf", "w") as f:
            f.write(SESSION)
        self.env = dict(
            os.environ, XDG_RUNTIME_DIR=self.folder, PIPEWIRE_RUNTIME_DIR=self.folder, XDG_CONFIG_HOME=config,
            XDG_STATE_HOME=self.folder, PULSE_SERVER=self.server,
        )  # fmt: skip
        out = open(log, "a")
        self.processes = []
        for command in (["pipewire", "-c", config + "/graph.conf"], ["wireplumber"], ["pipewire-pulse"]):
            self.processes.append(subprocess.Popen(command, env=self.env, stdout=out, stderr=out))
            time.sleep(0.7)
        until("the sound server", lambda: "nowhere" in self.ask("list", "short", "sinks"))

    @property
    def server(self):
        return f"unix:{self.folder}/pulse/native"

    def ask(self, *words):
        return subprocess.run(["pactl", *words], env=self.env, capture_output=True, text=True, timeout=5).stdout

    def heard(self):
        return self.loudest() > 1000

    def loudest(self, seconds=1.0):
        """The highest level heard (of 32768) for a while."""
        p = subprocess.Popen(
            ["parec", "-d", "nowhere.monitor", "--format=s16le", "--channels=1", "--rate=8000", "--latency-msec=50"],
            env=self.env, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        )  # fmt: skip
        time.sleep(seconds + 0.3)
        p.terminate()
        heard = memoryview(p.communicate()[0])
        return max((abs(v) for v in heard[: len(heard) // 2 * 2].cast("h")), default=0)

    def stop(self):
        for p in reversed(self.processes):
            p.terminate()
            p.wait()
