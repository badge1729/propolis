// Public regression cases. Keep agents outside this tree. For real comparisons
// substitute fresh private tasks with the same fields and independent checks.
const prove = (id, prompt) => ({ id, group: 'prose', prompt });
const repair = (id, goal, broken) => ({
  id, group: 'lean', goal,
  prompt: 'Repair this Lean 4 proof using the pinned toolchain and no imports. Return only the tactic body after by.\nGoal: ' + goal + '\nFailed proof: ' + broken,
});
const resume = (id, old, deduction, fact, current) => ({
  id, group: 'resume', history: [old, deduction, fact, current],
  prompt: 'Continue from the saved project. Identify the superseded inference. Prove or refute the current statement, explaining whether the other recorded fact helps.',
});
const witness = (id, prompt, test) => ({
  id, group: 'witness', prompt: prompt + ' Return only the requested JSON array.', test,
});
const integers = (x, n, lo, hi) => Array.isArray(x) && x.length === n &&
  x.every(v => Number.isSafeInteger(v) && v >= lo && v <= hi);
const unique = xs => new Set(xs).size === xs.length;
const sums = (a, k) => a.reduce((s, n) => s + n ** k, 0);
const gaps = xs => xs.flatMap((x, i) => xs.slice(i + 1).map(y => Math.abs(x - y))).sort().join(',');
const mul = ([a, b, c, d], [x, y, z, t]) => [a * x + b * z, a * y + b * t, c * x + d * z, c * y + d * t];
const ordered = a => a.every((x, i) => !i || a[i - 1] < x);

export const tasks = [
  prove('cycle', 'Claim: a simple graph on n ≥ 3 vertices with minimum degree ≥ n/2 has a Hamiltonian cycle. A draft stops at “each nonadjacent pair has a common neighbor.” Explain the gap and prove or refute the claim.'),
  prove('compact', 'On [0,1], a sequence of continuous functions converges pointwise to zero. A draft takes a finite subcover to deduce uniform convergence. Identify the gap, settle the claim, and treat the case of nonnegative functions decreasing pointwise.'),
  prove('family', 'A commuting family of diagonalizable linear maps on a finite-dimensional complex vector space is simultaneously diagonalizable. A draft only inducts on the number of maps. Repair the argument for a possibly infinite family or give a counterexample.'),
  prove('clustering', 'A bounded real sequence has successive differences tending to zero. A draft incorrectly infers it is Cauchy. Show why and determine whether its subsequential limits form a closed interval.'),
  prove('shifts', 'For a finite nonempty subset A of the integers, a draft argues that |A+A| ≥ 2|A|−1 by treating translates as disjoint. Repair the bound and characterize equality.'),
  prove('continuity', 'Suppose a continuous map f from the real line to itself satisfies f(f(x)) = x. A draft concludes f is the identity because f is injective. Classify the possibilities for the number of fixed points, with proofs.'),
  repair('triangle', '∀ n : Nat, n * (n + 1) % 2 = 0', 'intro n; rfl'),
  repair('rotation', '∀ xs ys : List Nat, (xs ++ ys).reverse = ys.reverse ++ xs.reverse', 'intro xs ys; rfl'),
  repair('cutoff', '∀ n m : Nat, n ≤ m → n + (m - n) = m', 'intro n m h; exact h'),
  repair('iteration', '∀ (f : Nat → Nat), (∀ x, f (f x) = x) → ∀ a b, f a = f b → a = b', 'intro f h a b heq; exact heq'),
  repair('branch', '∀ P Q R : Prop, (P ∨ Q) → (P → R) → (Q → R) → R', 'intro P Q R h u v; exact u h'),
  repair('tail', '∀ xs : List Nat, xs.length = 0 ↔ xs = []', 'intro xs; constructor; intro h; rfl'),
  witness('equal-powers', 'Find a partition of 0..15 into two groups of eight with equal sums of first, second and third powers. Return one group.', a =>
    integers(a, 8, 0, 15) && unique(a) && [1, 2, 3].every(k => 2 * sums(a, k) === sums([...Array(16).keys()], k))),
  witness('distances', 'Give two sorted six-element subsets of 0..17 both containing 0 and 17, identical pairwise distance multisets, neither equal nor reflections. Return [A,B].', pair =>
    Array.isArray(pair) && pair.length === 2 && pair.every(a => integers(a, 6, 0, 17) && a[0] === 0 && a[5] === 17 && ordered(a)) &&
    gaps(pair[0]) === gaps(pair[1]) && pair[0].some((x, i) => x !== pair[1][i]) && pair[0].some((x, i) => x !== 17 - pair[1][5 - i])),
  witness('involutions', 'Find two noncommuting integer 2×2 matrices squaring to identity with entries in [-4,4]. Return [A,B] with each matrix flattened row-major.', pair =>
    Array.isArray(pair) && pair.length === 2 && pair.every(a => integers(a, 4, -4, 4) && mul(a, a).join() === '1,0,0,1') &&
    mul(...pair).join() !== mul(pair[1], pair[0]).join()),
  witness('permutation', 'Give a permutation of 1..9 with no increasing or decreasing subsequence of length four.', a =>
    integers(a, 9, 1, 9) && unique(a) && [1, -1].every(sign => {
      const best = [];
      for (const x of a) best.push(1 + Math.max(0, ...best.map((k, i) => sign * (x - a[i]) > 0 ? k : 0)));
      return Math.max(...best) < 4;
    })),
  witness('progression', 'Give eight distinct integers in 0..26 with no three-term arithmetic progression.', a =>
    integers(a, 8, 0, 26) && unique(a) && a.every(x => a.every(y => x === y || !a.includes(2 * y - x)))),
  witness('two-cubes', 'Find four distinct positive integers ≤ 100 such that a³+b³ = c³+d³. Return [a,b,c,d].', a =>
    integers(a, 4, 1, 100) && unique(a) && sums(a.slice(0, 2), 3) === sums(a.slice(2), 3)),
  resume('roots', 'The monic real quadratic has a negative constant. Claim: there are two distinct real roots.', 'Opposite signs at zero and both tails give two crossings.', 'The discriminant is b²−4c.', 'The monic real quadratic has nonpositive constant. Claim: there are two distinct real roots.'),
  resume('bipartite', 'Every tree is bipartite.', 'Color vertices by depth parity, since edges join consecutive levels in a tree.', 'An odd cycle obstructs bipartiteness.', 'Every connected triangle-free simple graph is bipartite.'),
  resume('extremum', 'A continuous real function on [0,1] attains its supremum.', 'The domain is compact, so its continuous image is compact.', 'Lipschitz continuity implies uniform continuity.', 'Every real Lipschitz function on (0,1) attains its supremum.'),
  resume('monotone', 'A bounded increasing real sequence converges.', 'It converges to the supremum of its terms.', 'Convergence depends only on a tail.', 'A bounded eventually decreasing real sequence converges.'),
  resume('surjection', 'An injective endomorphism of a finite-dimensional vector space is onto.', 'Rank-nullity gives rank equal to the finite dimension.', 'The powers of t form a basis of the polynomial space.', 'Every injective linear map from the real polynomial space to itself is onto.'),
  resume('zero-sum', 'If n numbers in [0,1] sum to zero then all vanish.', 'Each term lies between zero and the sum.', 'A real square is nonnegative and vanishes exactly at zero.', 'If the sum of the squares of n real numbers is zero then all the numbers vanish.'),
];
