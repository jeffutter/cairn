# Checkout rewrite

Move checkout to a single page and take card payments through one provider.

## Flow

![Checkout flow](cairn:FLOW)

## Rollout

1. Ship behind a flag to 5% of carts.
2. Watch error rate and conversion for two days.
3. Turn the flag on for everyone.

## Payments

Retry a declined card twice before showing an error.

## Risks

Old carts have no currency field, so they default to USD.
