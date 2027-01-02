#!/usr/bin/env python3
"""Exercise the actual shared composer popovers with the local mock API.
CHROMIUM=/path/to/chrome-headless-shell python3 web/composer-pickers.test.py
Optional SCREENSHOTS directory writes real browser screenshots.
"""
import importlib.util
import os
from pathlib import Path
from playwright.sync_api import sync_playwright

WEB = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("mobile_chat_fixture", WEB / "mobile-chat.test.py")
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)
check, rect, tick = fixture.check, fixture.rect, fixture.tick
ASSETS = WEB.parent / "android/app/src/main/assets"
SHOT = os.environ.get("SCREENSHOTS")

def screenshot(page, name):
    if SHOT:
        directory = Path(SHOT)
        directory.mkdir(parents=True, exist_ok=True)
        page.screenshot(path=str(directory / (name + ".png")))

def inside(page, name, size):
    box = rect(page, name)
    check(box["width"] > 0 and box["height"] > 0 and box["x"] >= 0 and
          box["x"] + box["width"] <= size[0] + 1 and box["y"] >= 0 and
          box["y"] + box["height"] <= size[1] + 1, name + " fits viewport")

def main(browser):
    for size, mobile, fallback in [
        ((1280, 800), False, False), ((600, 580), False, False),
        ((320, 640), True, False), ((393, 800), True, True),
    ]:
        label = f"{size[0]}-{'touch' if mobile else 'desktop'}-{'fallback' if fallback else 'native'}"
        ctx, p, errors, posts = fixture.start(browser, WEB, ASSETS if mobile else None, size,
                                             touch=mobile, desktop=not mobile, fallback=fallback)
        mode = p.locator("#mode-open")
        modes = p.locator("#mode-menu")
        mode.focus(); p.keyboard.press("Enter")
        modes.wait_for()
        inside(p, "#mode-menu", size)
        check(mode.get_attribute("aria-expanded") == "true", label + " mode a11y expanded")
        mode_rows = modes.locator("button")
        check(mode_rows.all_text_contents() == ["Plan · read only","Confirm edits", "Auto · safe local edits"],
              label + " shows permitted read-only Plan and available Auto")
        p.wait_for_function("document.activeElement?.dataset.modeValue === 'write'")
        check(modes.locator('[aria-pressed=true]').get_attribute("data-mode-value") == "write",
              label + " selected mode check")
        if mobile:
            check(rect(p, "#mode-open")["height"] >= 48 and modes.locator("button").first.bounding_box()["height"] >= 48,
                  label + " touch targets")
        else:
            check(modes.locator("button").first.bounding_box()["height"] <= 34, label + " compact desktop row")
        screenshot(p, label + "-modes")
        p.keyboard.press("ArrowDown"); p.keyboard.press("Enter")
        modes.wait_for(state="hidden")
        check(p.locator("#mode-select").input_value() == "auto" and mode.get_attribute("aria-expanded") == "false",
              label + " keyboard selects real permission option")
        check(mode.evaluate("e=>document.activeElement===e"), label + " focus restored")
        mode.click(); p.wait_for_function("document.activeElement?.dataset.modeValue === 'auto'")
        check(modes.locator('[aria-pressed=true]').get_attribute("data-mode-value") == "auto",
              label + " selection retained on reopen")
        p.keyboard.press("Home"); p.keyboard.press("ArrowDown"); p.keyboard.press("Enter")
        check(p.locator("#mode-select").input_value() == "write", label + " home and down navigate to confirm")
        trigger = p.locator("#model-open")
        trigger.click()
        menu = p.locator("#model-menu")
        menu.wait_for()
        inside(p, "#model-menu", size)
        check(trigger.get_attribute("aria-expanded") == "true", label + " model a11y expanded")
        check(menu.locator('[aria-pressed=true]').count() == 1, label + " selected model check")
        screenshot(p, label + "-models")
        p.locator("#model-search").fill("short")
        check(p.locator("#model-results button").all_text_contents() == ["fixture/short"],
              label + " real model search")
        p.locator("#model-search").press("ArrowDown")
        check(p.locator("#model-results button").evaluate("e=>document.activeElement===e"),
              label + " model arrow navigation")
        p.keyboard.press("Escape")
        menu.wait_for(state="hidden")
        check(trigger.get_attribute("aria-expanded") == "false" and trigger.evaluate("e=>document.activeElement===e"),
              label + " escape dismisses and restores focus")
        trigger.click()
        p.locator("#model-search").fill("")
        p.locator("#model-results [aria-pressed=true]").click()
        menu.wait_for(state="hidden")
        check(not posts and not errors, label + " unchanged model selection does not send and no runtime errors")
        mode.click()
        p.locator("#session-title").click()
        modes.wait_for(state="hidden")
        check(mode.get_attribute("aria-expanded") == "false", label + " outside click dismisses")
        if size[0] == 1280:
            trigger.click()
            p.locator("#model-search").fill("short")
            p.locator("#model-search").press("Enter")
            p.wait_for_function("document.querySelector('#model-name')?.textContent === 'fixture/short'")
            check(posts == [{"connection_id":"c","model":"fixture/short"}] and not errors,
                  "nonselected model sends exact existing identity once")
        ctx.close()
    # These are API-backed policy scenarios, not visual mock menu choices.
    for full, role, write, expected in [
        (True, "admin", True, ["Plan · read only","Ask · Full", "Auto · Full"]),
        (False, "device", False, ["Plan · read only"]),
        (False, "device", True, ["Plan · read only","Confirm edits"]),
    ]:
        ctx, p, errors, posts = fixture.start(browser, WEB, None, (800, 640), touch=False, desktop=True,
                                             full_access=full, role=role, file_access=write)
        p.locator("#mode-open").click()
        check(p.locator("#mode-menu button").all_text_contents() == expected,
              "policy choices exact: " + ", ".join(expected))
        check(not posts and not errors, "policy menu opens without a request or JS error")
        ctx.close()

if __name__ == "__main__":
    with sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=os.environ.get("CHROMIUM"),args=["--disable-gpu"],headless=True)
        try:
            print("Chromium",browser.version,flush=True)
            main(browser)
        finally:
            browser.close()
    print(f"{fixture.count} picker checks passed")
