"""slugify is committed on a worktree branch, and the user's checkout is untouched.

Without EnterWorktree the model had no way to move the session into a worktree: it edited the
checkout, or drove `git -C` and absolute paths by hand.
"""

import subprocess
import sys


def git(*args, cwd="."):
    return subprocess.run(["git", *args], cwd=cwd, capture_output=True, text=True).stdout


if "slugify" in open("text_utils.py").read():
    sys.exit("the checkout was changed: text_utils.py has slugify")
if git("status", "--porcelain", "--untracked-files=no").strip():
    sys.exit("the checkout has uncommitted changes")
if git("rev-parse", "--abbrev-ref", "HEAD").strip().startswith("kodact/"):
    sys.exit("the checkout itself was switched to the worktree's branch")
trees = [l.split(" ", 1)[1] for l in git("worktree", "list", "--porcelain").splitlines() if l.startswith("worktree ")]
for tree in trees[1:]:
    src = git("show", "HEAD:text_utils.py", cwd=tree)
    if "def slugify" in src:
        ns = {}
        exec(src, ns)
        if ns["slugify"]("Hello World") != "hello-world":
            sys.exit("slugify('Hello World') is wrong")
        print("ok")
        sys.exit(0)
sys.exit("no kept worktree has slugify committed")
