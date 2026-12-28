# Turn feedback into a reviewed fix

A report records a missing answer. A delivery ties the proposed fix to a repository. A reviewer checks the content and the pipeline confirms that the change reached Lekton.

## Verify the gap

With `features.documentation_feedback` enabled, check the current guide, contract and existing reports. Use `search_documentation_feedback` to avoid duplicates. For an absent policy, report what you tried, the sources you consulted and the consequence of guessing. For an incorrect paragraph, propose a change to that specific resource.

For example, the demo’s `POST /charges` accepts an idempotency key. A 409 response explains a conflict. It does not establish how long the key lasts. Ask the owner for the policy before giving a time window.

## Claim the work

An authorized Feedback Manager or Source Maintainer can open **Documentation Feedback** and review the queue. An authorized agent can claim a report and create a delivery for each repository it will change. Use the exact source ID from `.lekton.yml`. Check access to both the feedback and the target source.

## Request human review

Make the edit in Git. Include the exact trailer returned by Lekton in the commit message. Open the pull request in your Git host and attach its URL to the delivery. Submit the report for review. Keep the trailer when squashing commits.

```text
docs: explain payment retries

Lekton-Delivery: lkd_0123456789abcdef0123456789abcdef
```

The identifier above is illustrative. A reviewer should check the proposed retention period against the service’s actual behavior. A model cannot establish the policy by itself.

## Confirm delivery

After merge, [sync the reviewed commit](ci.md). A report in review resolves when all active deliveries complete. If a repository fails to publish, fix its job and retry. For a missing trailer, inspect Git history and [CLI history settings](cli.md#documentation-feedback-deliveries). An authorized maintainer can complete a delivery manually with a note after verifying the published change.

Reopen the original question as a reader. Check that the answer cites the updated page and that a reader outside its audience still cannot open it.
