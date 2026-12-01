"""The same commands from your own shell: submit, comment, revise."""
COLS, ROWS = 106, 22


def run(t):
    t.run("D=$PWD; source /private/tmp/cairn-demo/env.sh; source $D/prompt.sh; "
          "sed -i 's/cairn:FLOW/the flow/' docs/plan.md; set +m; export CAIRN_ROLE=reviewer; clear")
    t.show()
    t.sleep(0.5)
    t.type("id=$(cairn --json submit docs/plan.md | jq -r .id); cairn view $id", 0.024)
    t.key("enter")
    t.sleep(1.5)
    t.type('cairn comment add $id "Name the provider." --section Payments', 0.026)
    t.key("enter")
    t.sleep(1.5)
    t.type("cairn comment list $id", 0.028)
    t.key("enter")
    t.sleep(2)
    t.type("sed -i 's/Retry a declined card/With Stripe, retry a declined card/' docs/plan.md", 0.018)
    t.key("enter")
    t.sleep(0.6)
    t.type("cairn edit $id docs/plan.md --base 1 --addresses 1 && cairn comment list $id", 0.024)
    t.key("enter")
    t.sleep(3.5)
