# Part II. The machine steering itself

## What Circuitry borrows from Gordon Pask

Gordon Pask was a British cybernetician who built machines that adapted to the people around them. Musicolour, first built in 1953, was a light show that answered a musician's playing. SAKI, from 1956, trained keyboard operators and adjusted itself to each of them. The Colloquy of Mobiles, shown in London in 1968, was a group of hanging figures that responded to each other and to visitors.

His conversation theory asks how two parties come to understand something. Nobody hands understanding over, was his answer. One explains a topic. The other explains it back, and says how it follows from other things they know. They correct each other and go round again, until they agree. That includes the agreement to disagree, "with some knowledge of why and how we disagree".[^pask-1988] The parties can be people or machines, and one person can hold such a conversation alone.

Circuitry is not an implementation of this theory, and a language model that reads its own draft is not what Pask meant by somebody who understands. But three of his ideas are in the language, and the next three chapters are easier to follow if you know them.

**A conversation needs a common place.** The steps of a document don't call each other. Each one puts what it has to say into the shared state, where every later step can read it, and you can too, long after the run. That is what Part I was about.

**Going round again is the work, not a failure.** Let one prompt write and another one criticize, put both in a `loop`, and you have an exchange of explanation and correction. It ends when they agree, or at the limit you set.

**A system can choose its own next goal.** Pask wrote of "control mechanisms that lay their own plans",[^pask-1961] and, about people: "In general, the generation of new goals involves operations in which the human being becomes his own observer."[^pask-1970] A `reflector` observes what the run has done so far, and writes what it should do next.

So far, every document in this book was an open loop. Each decision was made before the run began: by you, at your desk. A chain of a hundred prompts can't surprise you, because nothing that it finds out changes what it does next. From here on it can.

[^pask-1988]: Gordon Pask, "Learning Strategies, Teaching Strategies, and Conceptual or Learning Style", in R. R. Schmeck (ed.), *Learning Strategies and Learning Styles* (New York: Plenum, 1988), p. 85.

[^pask-1961]: Gordon Pask, *An Approach to Cybernetics* (London: Hutchinson, 1961), p. 11.

[^pask-1970]: Gordon Pask, "The Meaning of Cybernetics in the Behavioural Sciences", in J. Rose (ed.), *Progress of Cybernetics*, vol. 1 (London: Gordon and Breach, 1970), p. 39.
