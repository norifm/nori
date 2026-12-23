// Read by svelte-check and Vite. Svelte warns of these three as deprecated and still runs them; the shell uses
// them throughout. Any other warning fails the check.
const kept = ["class_directive_deprecated", "action_deprecated", "const_tag_deprecated"];

export default { compilerOptions: { warningFilter: (w) => !kept.includes(w.code) } };
