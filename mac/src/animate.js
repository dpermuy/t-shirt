// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Servo has no Web Animations yet. Sites that fade things in with element.animate(), such as
// GitHub, otherwise leave them invisible. This stands in for it: it moves the element to the last
// keyframe with a CSS transition, which Servo has, and answers like an animation that plays once.
(() => {
    if (typeof Element === "undefined" || Element.prototype.animate) {
        return;
    }

    // The last keyframe, as property names and values.
    const lastFrame = (keyframes) => {
        if (!keyframes) {
            return {};
        }
        if (Array.isArray(keyframes)) {
            return Object.assign({}, ...keyframes);
        }
        const frame = {};
        for (const [property, value] of Object.entries(keyframes)) {
            frame[property] = Array.isArray(value) ? value[value.length - 1] : value;
        }
        return frame;
    };
    const skipped = new Set(["offset", "easing", "composite"]);
    const cssName = (property) =>
        property === "cssFloat" ? "float" : property.replace(/[A-Z]/g, (letter) => "-" + letter.toLowerCase());

    class StandInAnimation extends EventTarget {
        constructor(element, frame, timing) {
            super();
            this.effect = { target: element, getTiming: () => timing, getKeyframes: () => [frame] };
            this.id = timing.id || "";
            this.playbackRate = 1;
            this.startTime = null;
            this.currentTime = 0;
            this.playState = "running";
            this.pending = false;
            this.replaceState = "active";
            this.onfinish = null;
            this.oncancel = null;
            this.onremove = null;
            this.ready = Promise.resolve(this);
            this.finished = new Promise((resolve, reject) => {
                this._resolve = resolve;
                this._reject = reject;
            });
            // Nobody has to wait for a cancelled animation.
            this.finished.catch(() => {});
            this._element = element;
            this._frame = frame;
            this._timing = timing;
            this._timer = null;
            this._start();
        }

        _start() {
            const { duration = 0, delay = 0, easing = "linear" } = this._timing;
            const style = this._element.style;
            const properties = Object.keys(this._frame).filter((property) => !skipped.has(property));
            const time = Math.max(0, Number(duration) || 0);
            // What to go back to afterwards, unless the animation fills forwards.
            this._before = {
                transition: style.transition,
                values: properties.map((property) => [cssName(property), style.getPropertyValue(cssName(property))]),
            };
            style.transition = properties
                .map((property) => `${cssName(property)} ${time}ms ${easing} ${Math.max(0, delay)}ms`)
                .join(", ");
            // Let the current values take effect first, or nothing transitions.
            void this._element.offsetWidth;
            for (const property of properties) {
                style.setProperty(cssName(property), String(this._frame[property]));
            }
            this._timer = setTimeout(() => this.finish(), time + Math.max(0, delay));
        }

        finish() {
            if (this.playState === "finished") {
                return;
            }
            clearTimeout(this._timer);
            this.playState = "finished";
            const fill = this._timing.fill || "auto";
            const style = this._element.style;
            style.transition = this._before.transition;
            if (fill !== "forwards" && fill !== "both") {
                for (const [property, value] of this._before.values) {
                    style.setProperty(property, value);
                }
            }
            this.currentTime = (Number(this._timing.duration) || 0) + (Number(this._timing.delay) || 0);
            const event = new Event("finish");
            if (typeof this.onfinish === "function") {
                this.onfinish.call(this, event);
            }
            this.dispatchEvent(event);
            this._resolve(this);
        }

        cancel() {
            if (this.playState === "idle") {
                return;
            }
            clearTimeout(this._timer);
            this.playState = "idle";
            const event = new Event("cancel");
            if (typeof this.oncancel === "function") {
                this.oncancel.call(this, event);
            }
            this.dispatchEvent(event);
            this._reject(new DOMException("The animation was cancelled", "AbortError"));
        }

        play() {}
        pause() {}
        reverse() {}
        persist() {}
        commitStyles() {}
        updatePlaybackRate(rate) {
            this.playbackRate = rate;
        }
    }

    Element.prototype.animate = function (keyframes, options) {
        const timing = typeof options === "number" ? { duration: options } : Object.assign({}, options);
        if (timing.duration === "auto") {
            timing.duration = 0;
        }
        return new StandInAnimation(this, lastFrame(keyframes), timing);
    };
    Element.prototype.getAnimations = function () {
        return [];
    };
    if (typeof Document !== "undefined" && !Document.prototype.getAnimations) {
        Document.prototype.getAnimations = function () {
            return [];
        };
    }
})();
