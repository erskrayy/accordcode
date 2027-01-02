#!/usr/bin/env python3
"""Real embedded AccordCode UI + real Git fixture and local authenticated API.
Usage: ACCORDCODE_BIN=/path/to/accordcode CHROMIUM=/usr/bin/chromium
       SCREENSHOTS=/path/to/out python3 web/git-review.test.py
"""
import hashlib,json,os,subprocess,tempfile,time,urllib.request,urllib.error
from pathlib import Path
from playwright.sync_api import sync_playwright
TOKEN="accord-qa-git-review-token-1234567890"
WEB=Path(__file__).resolve().parent
N=0
def check(ok,label):
    global N
    assert ok,label
    N+=1;print("ok",N,label,flush=True)
def git(root,*args):
    env=dict(os.environ,GIT_CONFIG_GLOBAL="/dev/null",GIT_CONFIG_SYSTEM="/dev/null")
    return subprocess.check_output(["/usr/bin/git",*args],cwd=root,env=env,stderr=subprocess.STDOUT).decode()
def fixture(root):
    git(root,"init","-b","main")
    github=root/"web";github.mkdir()
    (root/"desktop").mkdir()
    (root/"crates/cli/src").mkdir(parents=True)
    (root/"android/app/src/main/java/su/accord").mkdir(parents=True)
    (github/"app.js").write_text("""function renderWorkspace(workspace) {
  const title = document.getElementById("workspace-title");
  title.textContent = workspace.name;
  return workspace;
}

async function loadWorkspace() {
  const response = await fetch("/api/v1/desktop/workspace");
  const workspace = await response.json();
  renderWorkspace(workspace);
}

function renderDiff(text) {
  return text.split("\\n").map(line => line.trim()).join("\\n");
}
""")
    (root/"Cargo.toml").write_text('name = "accordcode"\nbuild = 10031\n')
    (root/"desktop/native_bridge.py").write_text('class DesktopBridge:\n    def start(self):\n        return "ready"\n')
    (root/"README.md").write_text("# AccordCode\n\nLocal desktop workspace.\n")
    (root/"crates/cli/src/workspace.rs").write_text('pub fn render_workspace() {\n    println!("workspace");\n}\n')
    (root/"android/app/src/main/java/su/accord/MainActivity.java").write_text("package su.accord;\nclass MainActivity {}\n")
    git(root,"add",".")
    git(root,"-c","user.name=Accord QA","-c","user.email=qa@example.invalid","commit","-m","fixture")
    git(root,"update-ref","refs/remotes/origin/main","HEAD")
    git(root,"switch","-c","android/candidate-clean")
    (root/"README.md").write_text("# AccordCode\n\nLocal desktop workspace.\n\n## Native Git review\n\nInspect staged and working changes without sending source to a model.\n")
    (root/"crates/cli/src/workspace.rs").write_text('pub fn render_workspace() {\n    println!("workspace");\n}\n\npub struct GitStatus {\n    pub branch: String,\n    pub changed_files: usize,\n}\n')
    git(root,"add","README.md","crates/cli/src/workspace.rs")
    git(root,"-c","user.name=Accord QA","-c","user.email=qa@example.invalid","commit","-m","review groundwork")
    (github/"app.js").write_text("""function renderWorkspace(workspace) {
  const title = document.getElementById("workspace-title");
  title.textContent = workspace.name;
  const branch = document.getElementById("branch-open");
  branch.textContent = workspace.git?.branch ?? "No repository";
  return workspace;
}

async function loadWorkspace() {
  const response = await fetch("/api/v1/desktop/workspace");
  if (!response.ok) throw new Error("Workspace unavailable");
  const workspace = await response.json();
  renderWorkspace(workspace);
}

function renderDiff(text) {
  return text.split("\\n").map(line => ({
    kind: line.startsWith("+") ? "add" : line.startsWith("-") ? "del" : "context",
    text: line,
  }));
}
""")
    git(root,"add","web/app.js")
    with (github/"app.js").open("a") as out:out.write('\n// Refresh the repository after a completed task.\nwindow.addEventListener("focus", loadWorkspace);\n')
    (root/"Cargo.toml").write_text('name = "accordcode"\nbuild = 10032\n')
    with (root/"desktop/native_bridge.py").open("a") as out:out.write('\n    def git_status(self):\n        return self.request("/desktop/git/status")\n')
    (root/"android/app/src/main/java/su/accord/MainActivity.java").write_text("package su.accord;\nclass MainActivity {\n    void onWorkspaceChanged() {}\n}\n")
    (root/"docs").mkdir()
    (root/"docs/git-review.md").write_text("# Git review\n\nRead-only by default.\nNo automatic fetch or push.\n")
def request(origin,path,body=None,token=TOKEN):
    headers={"Authorization":"Bearer "+token} if token else {}
    if body is not None:headers["Content-Type"]="application/json"
    req=urllib.request.Request(origin+"/api/v1/desktop/git/"+path,data=None if body is None else json.dumps(body).encode(),headers=headers)
    try:
        with urllib.request.urlopen(req,timeout=10) as response:return response.status,json.load(response)
    except urllib.error.HTTPError as error:
        return error.code,json.load(error)
def shot(page,name):
    if folder:=os.environ.get("SCREENSHOTS"):
        out=Path(folder);out.mkdir(parents=True,exist_ok=True)
        page.screenshot(path=str(out/name),animations="disabled")
def run(root,origin,browser):
    before=hashlib.sha256((root/".git/index").read_bytes()).hexdigest()
    status,summary=request(origin,"status")
    check(status==200 and summary["branch"]=="android/candidate-clean","real authenticated Git branch")
    check(summary["file_count"]==5 and summary["counts_complete"],"exact changed-file counts")
    check(request(origin,"status",token="")[0]==401,"unauthenticated Git status rejected")
    check(request(origin,"diff",{"path":"../private","scope":"working"})[0]==400,"traversal rejected")
    check(request(origin,"diff",{"path":"README.md","scope":"working"})[0]==400,"clean path rejected")
    check(request(origin,"diff",{"path":"web/app.js","scope":"working","command":"git push"})[0]==400,"arbitrary command rejected")
    status,data=request(origin,"diff",{"path":"web/app.js","scope":"staged","limit":100})
    check(status==200 and any(l["kind"]=="add" and l["new"] for l in data["lines"]),"real staged unified diff with line numbers")
    status,base=request(origin,"compare")
    check(status==200 and base["compare_base"]=="origin/main" and base["file_count"]==2,"local origin/main merge base comparison")
    check(hashlib.sha256((root/".git/index").read_bytes()).hexdigest()==before,"Git index unchanged")
    page=browser.new_page(viewport={"width":1280,"height":800},reduced_motion="reduce")
    errors=[];page.on("pageerror",lambda e:errors.append(str(e)))
    page.goto(origin+"/#desktop=1&token="+TOKEN)
    page.locator("#branch-open").wait_for(state="visible",timeout=10000)
    check("android/candidate-clean" in page.locator("#branch-open").inner_text(),"real branch badge visible")
    page.locator("#branch-open").click()
    page.get_by_role("button",name="Review changes",exact=True).first.click()
    page.locator(".git-review-dialog").wait_for()
    page.locator(".git-file-row").first.wait_for()
    check(page.locator(".git-file-row").count()==5,"actual desktop review lists five changed files")
    page.locator(".git-file-row").filter(has_text="app.js").click()
    page.locator(".git-scope").filter(has_text="Staged").click()
    page.locator(".git-diff-line.add").first.wait_for()
    check(page.locator(".git-line-code").filter(has_text="branch.textContent").count()==1,"staged file diff rendered")
    shot(page,"git-review.png")
    page.locator(".git-scope").filter(has_text="Working tree").click()
    page.locator(".git-line-code").filter(has_text="window.addEventListener").wait_for()
    check(page.locator(".git-line-code").filter(has_text="window.addEventListener").count()==1,"working-tree diff rendered")
    page.locator(".git-view-tab").filter(has_text="Compare origin/main").click()
    page.locator(".git-file-row").filter(has_text="workspace.rs").wait_for()
    page.locator(".git-file-row").filter(has_text="workspace.rs").click()
    page.locator(".git-line-code").filter(has_text="pub struct GitStatus").wait_for()
    check("origin/main" in page.locator(".git-review-title").inner_text(),"local comparison shown in desktop")
    shot(page,"git-compare.png")
    page.locator(".git-view-tab").filter(has_text="Working changes").click()
    page.locator(".git-file-row").filter(has_text="app.js").wait_for()
    large=root/"docs/large.txt"
    large.write_text("<img src=x onerror=alert(1)>\n"+"".join("line "+str(i)+"\n" for i in range(1500)))
    page.locator(".git-review-header").get_by_role("button",name="Refresh").click()
    page.locator(".git-file-row").filter(has_text="large.txt").click()
    page.locator(".git-line-code").filter(has_text="<img src=x").wait_for()
    check(page.locator(".git-diff-body img").count()==0,"diff markup is literal text")
    next_button=page.locator(".git-pagination").get_by_role("button",name="Next")
    check(next_button.is_enabled(),"large diff pagination available")
    next_button.click()
    page.locator(".git-pagination").get_by_text("Lines 301",exact=False).wait_for()
    check(page.locator(".git-diff-line").count()<=300,"bounded diff page rendering")
    page.locator(".git-pagination").get_by_role("button",name="Previous").click()
    page.locator(".git-line-code").filter(has_text="<img src=x").wait_for()
    page.locator(".git-file-search").fill("Cargo.toml")
    check(page.locator(".git-file-row").count()==1,"file search filters")
    page.set_viewport_size({"width":390,"height":650})
    check(page.locator(".git-review-dialog").bounding_box()["width"]<=390,"compact Git dialog stays within viewport")
    page.keyboard.press("Escape")
    page.locator(".git-review-dialog").wait_for(state="hidden")
    check(not page.locator(".git-review-dialog").evaluate("e=>e.open"),"keyboard closes Git dialog")
    check(not errors,"no unhandled UI errors")
    check(hashlib.sha256((root/".git/index").read_bytes()).hexdigest()==before,"desktop review never changes index")
    page.close()
if __name__=="__main__":
    with tempfile.TemporaryDirectory(prefix="accord-git-fixture-") as work:
        root=Path(work)/"AccordCode";root.mkdir();fixture(root)
        storage=Path(work)/"storage"
        server=subprocess.Popen([os.environ["ACCORDCODE_BIN"],"serve","--storage",str(storage),"--cwd",str(root),"--port","0","--token",TOKEN],stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
        try:
            origin=None
            for line in server.stdout:
                if line.startswith("ACCORDCODE_SERVER_URL="):
                    origin=line.strip().split("=",1)[1];break
            assert origin,"server did not print local URL"
            with sync_playwright() as pw:
                browser=pw.chromium.launch(headless=True,executable_path=os.environ.get("CHROMIUM"),args=["--disable-gpu"])
                try:run(root,origin,browser)
                finally:browser.close()
        finally:
            server.terminate()
            try:server.wait(timeout=5)
            except subprocess.TimeoutExpired:server.kill();server.wait()
    print(f"{N} Git desktop checks passed")
