// The bridge gives this function a per-gesture name so it can resume
// unrelated debugger statements without mistaking them for our pause.
(receipt => {
  let pending = false, approvedUntil = 0;
  return {
    check: function bipFrameGuard_TOKEN() {
      pending = true;
      approvedUntil = 0;  // never on an earlier event's approval
      debugger;
      pending = false;
      // The two pages compare times: only the wall clock is common to them. Each of Chrome's processes ties timeOrigin
      // + now() to it once, when it starts: a sleep or a clock change between the starts of the page's process and of
      // the frame's leaves a gap, and every click in the frame was then refused.
      return Date.now() < approvedUntil;
    },
    approve(token, until) {
      if (!pending || token !== receipt) return false;
      approvedUntil = until;
      return true;
    },
  };
})
