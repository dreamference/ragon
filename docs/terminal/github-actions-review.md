# Review pull requests with GitHub Actions

Ragon can review a pull request diff on your own node and post a comment review
to the same pull request. The review uses the diff as its context and leaves
approval decisions to your reviewers.

Use a dedicated, disposable self-hosted Linux runner that can reach your node.
Install Ragon and the GitHub CLI on the runner before registering it. Restrict
runner egress to your Ragon node and the GitHub Actions and API endpoints your
repository needs. Keep other repositories and credentials off the runner.

Add this workflow to your default branch. Replace `FULL_RAGON_COMMIT_SHA` with
the full commit SHA of a Ragon release containing the action. Set the repository
variable `RAGON_NODE_URL` to your node's HTTP or HTTPS URL. If the node requires
a key, add its API key as the `RAGON_NODE_TOKEN` Actions secret.

```yaml
name: Ragon review
on:
  pull_request_target:
    types: [opened, synchronize, reopened]

permissions:
  pull-requests: write

concurrency:
  group: ragon-review-${{ github.event.pull_request.number }}
  cancel-in-progress: true

jobs:
  review:
    runs-on: [self-hosted, linux, ragon-review]
    timeout-minutes: 10
    steps:
      - uses: dreamference/ragon/.github/actions/ragon-review@FULL_RAGON_COMMIT_SHA
        with:
          enabled: ${{ vars.RAGON_PR_REVIEW }}
          token: ${{ github.token }}
          node-url: ${{ vars.RAGON_NODE_URL }}
          node-token: ${{ secrets.RAGON_NODE_TOKEN }}
```

Set `RAGON_PR_REVIEW` to `true` to turn on reviews. The action is off by default.
Unset the variable to turn it off. If the GitHub token is empty, the action logs
that it skipped fetching and publishing and exits successfully.

The workflow uses the trusted default-branch definition through
`pull_request_target`. Keep the job limited to the review action. Checking out
or executing pull request code in this job would give it access to a privileged
runner. The action fetches the PR diff as data, then runs `ragon exec` in a fresh
directory and Ragon home with the air gap on and shell tools and web search
disabled. The model receives the diff through your node. The GitHub token is
available to the GitHub CLI steps, and the review step receives only the node
connection settings. The action posts findings as plain text in a comment review
on the event's head commit. It skips an empty diff, a diff over 64 KiB, or a head
that changed while the diff was fetched.

[GitHub’s guidance for pull_request_target](https://docs.github.com/en/actions/reference/security/securely-using-pull_request_target)
