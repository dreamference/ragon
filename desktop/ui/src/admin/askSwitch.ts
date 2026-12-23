// The build-time switches of the Ask Ragon box. They are constants on purpose: no setting, no environment
// variable and no node answer changes them in a built app. Tests replace this module to reach the other side.

/**
 * Whether the app sends Ask's action messages at all (review, cancel, a reviewed run or step-up, isAskActing).
 * Off: Ask explains and links, whatever mode the node reports, and the change is made on its Admin page.
 */
export const ASK_ACTIONS_IN_APP: boolean = false;

/** Whether the Ask box is in the app. Off: no button, no panel, no shortcut and no Ask message of any kind. */
export const ASK_IN_APP: boolean = true;

/**
 * Whether Ask can target the Models area's catalogue cards. When enabling, regenerate the page and node
 * Ask references together so the node only suggests controls the app can reach.
 */
export const ASK_MODELS_CATALOGUE_IN_APP: boolean = false;
