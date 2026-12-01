"""An agent runs the same command."""
COLS, ROWS = 60, 18
FONT_SIZE = 22
SEED = "kinds"


def run(t):
    t.run("D=$PWD; source /private/tmp/cairn-demo/env.sh; source $D/prompt.sh; export CLAUDECODE=1; "
          "id=$(cairn --json list --kind markdown | jq -r '.artifacts[0].id'); clear")
    t.show()
    t.sleep(0.8)
    t.type("cairn outline $id", 0.045)
    t.key("enter")
    t.sleep(5.5)
