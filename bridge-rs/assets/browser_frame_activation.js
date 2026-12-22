// The bridge gives this function a per-gesture name so it can resume
// unrelated debugger statements without mistaking them for our pause.
(receipt => {
  let pending = false, approvedUntil = 0;
  return {
    check: function bipFrameGuard_TOKEN() {
      pending = true;
      debugger;
      pending = false;
      // The two pages compare times: only the wall clock is common to them. timeOrigin + now() drifts apart once the
      // computer has slept between their loads, and every click in the frame was then refused.
      return Date.now() < approvedUntil;
    },
    approve(token, until) {
      if (!pending || token !== receipt) return false;
      approvedUntil = until;
      return true;
    },
  };
})
