// Picture motion: a surface picture gets .is-visible the first time it scrolls into view, which
// starts its animations (see motion.css). Under reduced motion, or without IntersectionObserver,
// the pictures are marked at once so nothing waits for a scroll.
(function () {
  "use strict";
  var pictures = document.querySelectorAll(".surface-pic");
  if (pictures.length === 0) {
    return;
  }
  var reduceMotion =
    window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  if (reduceMotion || !("IntersectionObserver" in window)) {
    Array.prototype.forEach.call(pictures, function (picture) {
      picture.classList.add("is-visible");
    });
    return;
  }
  var observer = new IntersectionObserver(
    function (entries) {
      entries.forEach(function (entry) {
        if (entry.isIntersecting) {
          entry.target.classList.add("is-visible");
          observer.unobserve(entry.target);
        }
      });
    },
    { threshold: 0.25 }
  );
  Array.prototype.forEach.call(pictures, function (picture) {
    observer.observe(picture);
  });
})();
