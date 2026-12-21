// The bridge gives this function a per-gesture name so it can resume
// unrelated debugger statements without mistaking them for our pause.
(receipt => {
  let pending = false, approvedUntil = 0;
  return {
    check: function bipFrameGuard_TOKEN() {
      pending = true;
      debugger;
      pending = false;
      return performance.timeOrigin + performance.now() < approvedUntil;
    },
    approve(token, until) {
      if (!pending || token !== receipt) return false;
      approvedUntil = until;
      return true;
    },
  };
})
