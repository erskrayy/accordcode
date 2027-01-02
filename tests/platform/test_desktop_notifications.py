"""Local desktop notification policy, without a desktop daemon/audio device."""
import sys
import unittest
from pathlib import Path
from unittest.mock import patch
sys.path.insert(0,str(Path(__file__).resolve().parents[2]/"desktop"))
import native_rpc as native

A="prompt-"+"a"*32
B="prompt-"+"b"*32
C="prompt-"+"c"*32
def snap(attention=(),completed=(),enabled=True):
    return dict(attention=attention,completed=completed,enabled=enabled,sound=True,volume=45,language="ru")

class NotificationTests(unittest.TestCase):
    def test_baseline_foreground_background_deduplication(self):
        tracker=native.NotificationTracker()
        self.assertIsNone(tracker.observe("engine",snap(completed=(A,)),False,0))
        self.assertIsNone(tracker.observe("engine",snap((B,),(A,)),True,1))
        self.assertIsNone(tracker.observe("engine",snap((B,),(A,)),False,6))
        msg=tracker.observe("engine",snap((B,C),(A,)),False,7)
        self.assertEqual(msg,dict(kind="attention",title="AccordCode",body="Требуется твоё внимание.",sound=True,volume=45))
        self.assertIsNone(tracker.observe("engine",snap((B,C),(A,)),False,15))
        self.assertEqual(tracker.observe("engine",snap((),(A,C)),False,16)["kind"],"completed")
    def test_throttle_and_resolved_attention(self):
        tracker=native.NotificationTracker()
        tracker.observe("engine",snap(),False,0)
        self.assertEqual(tracker.observe("engine",snap((A,)),False,1)["kind"],"attention")
        self.assertIsNone(tracker.observe("engine",snap((A,B),(C,)),False,2))
        msg=tracker.observe("engine",snap((A,),(C,)),False,7)
        self.assertEqual(msg["kind"],"completed")
        self.assertIsNone(tracker.observe("engine",snap((A,B),(C,)),False,20))
        self.assertIsNone(tracker.observe("engine",snap(enabled=False),False,21))
        self.assertIsNone(tracker.observe("engine",snap((B,),(C,)),False,30))
        tracker.forget_missing([])
        self.assertFalse(tracker.workspaces)
    def test_snapshot_defaults_and_safe_metadata(self):
        with patch.object(native,"_notification_get",return_value={"preferences":{}}) as get:
            result=native.notification_snapshot("origin","token")
            self.assertFalse(result["enabled"])
            self.assertEqual(result["volume"],70)
            self.assertEqual(get.call_count,1)
        with patch.object(native,"_notification_get",side_effect=[{"preferences":{"agent_notifications":True,"notification_sound":True,"notification_volume":20}},{"attention":[A,A],"completed":[B]}]):
            result=native.notification_snapshot("origin","token")
            self.assertEqual(result["attention"],(A,))
            self.assertEqual(result["completed"],(B,))
        with patch.object(native,"_notification_get",side_effect=[{"preferences":{"agent_notifications":True}},{"attention":["private text"]}]):
            with self.assertRaises(ValueError):native.notification_snapshot("origin","token")
        with patch.object(native,"_notification_get",return_value={"preferences":{"notification_volume":True}}):
            with self.assertRaises(ValueError):native.notification_snapshot("origin","token")
    def test_only_local_metadata_paths(self):
        for origin,token,path in [("https://example.com","a"*64,native._NOTIFICATION_SETTINGS),("http://127.0.0.1:8080","bad",native._NOTIFICATION_STATUS),("http://127.0.0.1:8080","a"*64,"/secrets")]:
            with self.assertRaises(ValueError):native._notification_get(origin,token,path)
    def test_native_sound_and_settings(self):
        with patch.object(native,"_trusted_notification_binary",side_effect=lambda name:"/usr/bin/"+name):
            self.assertIsNone(native.notification_sound_argv("attention",0))
            self.assertIsNone(native.notification_sound_argv("attention",101))
            self.assertIsNone(native.notification_sound_argv("secret",50))
            self.assertEqual(native.notification_sound_argv("completed",100),["/usr/bin/canberra-gtk-play","--id=complete","--volume=0.00"])
            self.assertEqual(native.notification_sound_argv("attention",25)[-1],"--volume=-12.04")
            with patch.dict(native.os.environ,{"XDG_CURRENT_DESKTOP":"Hyprland"}):
                self.assertIsNone(native.notification_settings_argv())
            with patch.dict(native.os.environ,{"XDG_CURRENT_DESKTOP":"ubuntu:GNOME"}):
                self.assertEqual(native.notification_settings_argv(),["/usr/bin/gnome-control-center","notifications"])
        with patch.object(native,"_trusted_notification_binary",return_value=None):
            self.assertFalse(native.play_notification_sound("attention",100))
            self.assertFalse(native.notification_capabilities()["sound"])
if __name__=="__main__":unittest.main()
