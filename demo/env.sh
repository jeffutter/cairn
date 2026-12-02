# Sourced by seed.sh and by the capture scripts. Points cairn at a throwaway database and
# drops the shell into the sample project, so nothing touches your real data.
DEMO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
export DEMO_DIR
export CAIRN_DB="$DEMO_DIR/.work/cairn.db"
# Clear anything inherited from an agent session so the human/agent roles are explicit.
unset CLAUDECODE CLAUDE_CODE_ENTRYPOINT CLAUDE_CODE_CHILD_SESSION CLAUDE_CODE_SESSION_ID AI_AGENT PI_CODING_AGENT
unset CAIRN_ROLE CAIRN_AUTHOR CAIRN_SESSION CAIRN_PROJECT CAIRN_FORMAT CAIRN_URL CAIRN_PORT
export GIT_CONFIG_GLOBAL=/dev/null
export PS1=$'\n$ '
export NO_COLOR=
cd "$DEMO_DIR/.work/shopfront" 2>/dev/null || true

# `claude` as typed on screen, sandboxed for the Claude Code capture: Haiku, only the file, Bash
# and Skill tools, only `cairn` commands and edits inside the sample project allowed, anything
# else denied without prompting, no user settings, and no MCP servers.
claude() {
  CAIRN_AUTHOR=claude command claude --model claude-haiku-5-5 --tools "Bash,Skill,Read,Edit,Write" \
    --allowedTools "Bash(cairn *)" "Edit(./**)" --permission-mode dontAsk \
    --append-system-prompt "Run exactly one cairn command per Bash call. Never chain commands with ;, && or pipes. Edit the files under docs/ in place and never write copies elsewhere. Keep replies to three short lines." \
    --setting-sources project --strict-mcp-config "$@"
}
