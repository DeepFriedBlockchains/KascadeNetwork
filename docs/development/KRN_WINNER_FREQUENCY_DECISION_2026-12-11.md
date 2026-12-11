# KRN winner frequency: one draw per settling block or one per rewarded blue

Status: **OWNER DECISION REQUESTED.** Nothing here changes code or the approved reward
frequency. The current implementation (#183, `duet/krn-reward-integration-20261211`) draws
one winner per settling chain block. Experimental, disabled on every network.

## The question

On 2026-12-11 the owner approved, for continued isolated implementation, "One eligible KRN
lottery winner per qualifying reward block". Under the M-7 ordinal rule a reward is paid in
two places, so "reward block" has two readings:

- **A. Per settling block (implemented).** The chain block whose coinbase pays out runs one
  lottery. The winner receives the KRN share (8 %) of every Standard unit that block settles.
- **B. Per rewarded blue (per unit).** Every paid blue (every reward unit) runs its own
  lottery. One chain block can pay several winners.

Both readings pay exactly the same total: floor(8 %) of every Standard unit goes to some
eligible KRN. They differ in how many draws happen, how big each payment is, and what the
coinbase has to carry.

## Worked example

A chain block `C` merges three blues that own units 2,000,001, 2,000,002 and 2,000,003. Near
the start of the schedule each unit mints about 23.6 KCADE, so the KRN share of each unit is
about 1.89 KCADE. Two KRNs, X and Y, are eligible.

| | A. per settling block | B. per unit |
|---|---|---|
| Draws in `C` | 1 (at unit 2,000,003) | 3 |
| KRN outputs in `C`'s coinbase | 1: X gets about 5.67 | up to 3, for example X 1.89, Y 1.89, X 1.89 |
| Total to KRNs | about 5.67 | about 5.67 |

A block whose units straddle the 1,500 boundary (units 1,496 to 1,505, built in the
integration test) pays Bootstrap 90/10 for 1,496 to 1,500 under both readings. Under A one
winner takes 8 % of 1,501 to 1,505; under B each of those five units draws separately.

## Numbers at network scale

At 5 BPS there are 432,000 reward units a day. Early in the schedule that is about
10.2 million KCADE a day, of which about 816,000 is the 8 % KRN share. With 300 eligible KRNs
each KRN expects about 2,720 KCADE a day under **both** readings.

How often and how evenly a KRN is paid depends on `m`, the average number of blues a settling
block pays (1 on a straight chain; larger when blocks are produced in parallel):

| Reading | Draws a day | Expected wins per KRN a day | Daily spread (1 standard deviation) |
|---|---|---|---|
| B, per unit | 432,000 | 1,440 | about 2.6 % |
| A, m = 1 | 432,000 | 1,440 | about 2.6 % |
| A, m = 3 | 144,000 | 480 (each 3 times larger) | about 4.6 % |
| A, m = 10 | 43,200 | 144 (each 10 times larger) | about 8.3 % |

Over a week the spread shrinks by a factor of about 2.6, so the difference in fairness is
small for any realistic `m`.

## What each reading costs

**A. Per settling block (current code)**

- Fits the existing coinbase output bound: miners (at most k+1), one red-fee output,
  developer, and one KRN or KCF output, so at most k+4 outputs. The k+4 bound is already
  part of the gated design and is enforced in the integration test.
- One seed per block. One new KRN UTXO per settling block.
- K-1 wording "one eligible KRN selected per block" reads naturally as this.
- Slightly lumpier payouts when blocks merge many blues (table above).

**B. Per unit**

- Needs a consensus change to the output bound: up to k+1 distinct KRN outputs on top of the
  rest, so about 2k+4 outputs, or a rule that merges outputs paying the same winner.
- Needs a per-unit seed rule (seed for unit u derived from the block's entropy and u). This
  gives no extra grinding power, since all units of a block still share one source of
  entropy, but it is one more thing to specify and test.
- Up to one new KRN UTXO per unit: up to 432,000 a day (about 158 million a year), versus
  432,000 / m under A. Wallet and UTXO-index load grow accordingly.
- Smoothest payouts.
- The reference model already contains this variant (`krn_reward_states_for_units`) and
  the coinbase builder does not.

## Recommendation

Keep **A, one winner per settling block**. It pays KRNs the same amount, needs no change to
the output bound or the UTXO growth budget, and is what is built and tested. The only cost is
somewhat lumpier daily payouts when blocks merge many blues, which averages out within days.

This is a recommendation only. If the owner meant B, the coinbase builder, the output bound
and the seed rule must change together, and that change needs its own approval.

## Related open items

- Seed derivation (K-7 / E1). The placeholder uses the raw selected-parent hash. The
  integration test found that structured hashes (leading bits zero) always pick index 0, so
  the production seed should be a domain-separated hash rather than raw header bytes.
- KRN timing: activation 24 h then 72 h qualification (rewards about 96 h after
  registration, register K-4), or rewards at 72 h (account note "activation at 24 hours,
  rewards at 72 hours"). The code follows K-4.
