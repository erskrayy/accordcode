"""Offline-only native dictation fixture tests, no actual microphone or provider."""
import hashlib
import io
import os
from pathlib import Path
import sys
import tempfile
import threading
import time
import unittest
from unittest.mock import patch
sys.path.insert(0,str(Path(__file__).resolve().parents[2]/"desktop"))
import native_rpc as voice


class Dictation(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.record = self.executable("fake-parec", """
import os,sys,time
assert '--server=unix:/fixture' in sys.argv
assert '--device=fixture-microphone' in sys.argv
assert '--record' in sys.argv and '--raw' in sys.argv and '--rate=16000' in sys.argv
while True:
    os.write(1,b'\\x00\\x10'*8000)
    time.sleep(.04)
""")
        self.recognizer = self.executable("fake-whisper", """
import os,sys,wave
assert sys.argv[sys.argv.index('-l')+1]=='auto'
assert 'API_KEY' not in os.environ
with wave.open(sys.argv[sys.argv.index('-f')+1],'rb') as wav:
    assert wav.getframerate()==16000 and wav.getsampwidth()==2 and wav.getnchannels()==1
    assert wav.getnframes()>4000 and wav.readframes(1)==b'\\x00\\x10'
print('Привет, edit me! </script>')
""")
        self.events = []
        self.ready = threading.Event()
        self.transcribing = threading.Event()

    def executable(self,name,code):
        path = self.root/name
        path.write_text("#!"+sys.executable+"\n"+code)
        path.chmod(0o700)
        return str(path)

    def start(self):
        def event(detail):
            self.events.append(detail)
            if detail["state"]=="recording": self.ready.set()
            if detail["state"]=="transcribing": self.transcribing.set()
        session = voice.VoiceSession(self.root,event,lambda _:
            (self.record,self.recognizer,"fixture-model","unix:/fixture","fixture-microphone"))
        session.start()
        self.addCleanup(lambda:(session.cancel(),session.worker.join(3)))
        self.assertTrue(self.ready.wait(3))
        return session

    def test_record_stop_transcribe_ram_only(self):
        with patch.dict(os.environ,{"API_KEY":"fake-secret"}):
            session=self.start()
            time.sleep(.2)
            session.stop()
            self.assertTrue(session.done.wait(5))
        self.assertEqual([x["state"] for x in self.events],["recording","transcribing","result"])
        self.assertEqual(self.events[-1]["text"],"Привет, edit me! </script>")
        self.assertEqual(sorted(p.name for p in self.root.iterdir()),["fake-parec","fake-whisper"])
        script=voice.voice_event_script(self.events[-1])
        self.assertIn("accordcode:voice",script)
        self.assertIn("\\u041f",script)

    def test_cancel_recording_no_result(self):
        session=self.start()
        session.cancel()
        self.assertTrue(session.done.wait(3))
        self.assertEqual(self.events,[{"state":"recording"}])

    def test_cancel_transcribing_no_result(self):
        self.recognizer=self.executable("slow-whisper","import time\ntime.sleep(30)\nprint('late')")
        session=self.start()
        time.sleep(.2)
        session.stop()
        self.assertTrue(self.transcribing.wait(2))
        session.cancel()
        self.assertTrue(session.done.wait(4))
        self.assertEqual([x["state"] for x in self.events],["recording","transcribing"])

    def test_capture_failure_reports_error(self):
        self.record=self.executable("broken-parec","raise SystemExit(1)")
        session=self.start()
        self.assertTrue(session.done.wait(3))
        self.assertEqual(self.events[-1]["state"],"error")

    def test_missing_dependencies(self):
        events=[]
        def missing(_): raise ValueError(voice.VOICE_SETUP)
        session=voice.VoiceSession(self.root,events.append,missing)
        session.start()
        self.assertTrue(session.done.wait(3))
        self.assertEqual(events,[{"state":"error","message":voice.VOICE_SETUP}])

    def test_missing_tools_do_not_prompt_model_download(self):
        with patch.object(voice.os,"access",return_value=False):
            with self.assertRaises(ValueError) as raised:
                voice.voice_config(self.root)
        self.assertIn("whisper-cli",str(raised.exception))
        self.assertNotEqual(str(raised.exception),voice.VOICE_SETUP)

    def test_download_size_digest_and_atomic_cancel(self):
        from unittest.mock import MagicMock
        data=b"fixture model bytes"
        dest=self.root/"accordcode/voice/ggml-base.bin"
        opener=MagicMock()
        opener.open.side_effect=lambda *_a,**_k: io.BytesIO(data)
        with patch.dict(os.environ,{"XDG_DATA_HOME":str(self.root)}), \
             patch("urllib.request.build_opener",return_value=opener), \
             patch.object(voice,"VOICE_MODEL_SIZE",len(data)), \
             patch.object(voice,"VOICE_MODEL_SHA256",hashlib.sha256(data).hexdigest()):
            self.assertTrue(voice.install_voice_model(threading.Event(),lambda *_:None))
            self.assertEqual(dest.read_bytes(),data)
            self.assertTrue(voice.install_voice_model(threading.Event(),lambda *_:None))
            self.assertEqual(opener.open.call_count,1)
            cancel=threading.Event()
            self.assertFalse(voice.install_voice_model(cancel,lambda *_:cancel.set()))
            self.assertEqual(dest.read_bytes(),data)
            self.assertEqual(list(dest.parent.iterdir()),[dest])
            with patch.object(voice,"VOICE_MODEL_SHA256","0"*64):
                with self.assertRaises(ValueError):voice.install_voice_model(threading.Event(),lambda *_:None)
            self.assertEqual(dest.read_bytes(),data)
            self.assertEqual(list(dest.parent.iterdir()),[dest])


if __name__=="__main__":unittest.main()
