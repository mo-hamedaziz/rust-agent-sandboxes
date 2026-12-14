# Terminal part of the demo recording. Record the whole demo (this, then the browser part in
# ui-demo.py) with:  task demo:record   (from the repository root, cluster up)
# Needs: vhs (brew install vhs), a running cluster (task up), Ollama with qwen3.5:9b.

Output docs/demo/.build/terminal.mp4

Set Shell bash
Set FontSize 15
Set Width 1400
Set Height 860
Set Padding 24
Set TypingSpeed 35ms
Set Theme "Catppuccin Mocha"
Set WindowBar Colorful

Hide
Type "export PS1='\[\e[38;5;117m\]rust-agent-sandboxes\[\e[0m\] $ ' && clear" Enter
Sleep 500ms
Show

Type "# A warm pool of gVisor sandboxes and the Rust dispatcher, on a local Kind cluster" Enter
Type "kubectl get pods -n agent-sandboxes" Enter
Sleep 3s

Type "# The demo: a local model (qwen3.5:9b) runs uname, dmesg and curl in a sandbox" Enter
Type "# agent-cli -> Gateway on 127.0.0.1:8443 (TLS) -> agent loop, with a 1-hour Kubernetes token" Enter
Type "task agent:run" Enter
Wait@180s /sandboxes \$$/
Sleep 6s

Type "clear" Enter
Type "# The session's sandbox is gone; the pool already refilled" Enter
Type "kubectl get pods -n agent-sandboxes" Enter
Sleep 3s

Type "# Proof that the block is the policy: blocked, opened by a temporary policy, blocked again" Enter
Type "task egress:control" Enter
Wait@120s /sandboxes \$$/
Sleep 5s

Type "clear" Enter
Type "# And all of it in a browser: task ui" Enter
Sleep 2s
