// Runs delivery-order-center.js against a fake DOM and verifies refresh keeps edited fields.
// Usage: node delivery_order_center.mjs <static/js>
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import vm from "node:vm";

const source = readFileSync(join(process.argv[2], "delivery-order-center.js"), "utf8");

function makeField({ tagName, name, value = "", defaultValue = "", options = [] }) {
  return { tagName, name, value, defaultValue, options };
}

function makeForm({ action, to = "", fields = [] }) {
  const hiddenTo = to ? { value: to } : null;
  return {
    getAttribute: (attr) => (attr === "action" ? action : null),
    querySelector: (sel) => (sel === 'input[type="hidden"][name="to"]' ? hiddenTo : null),
    querySelectorAll: () => fields,
  };
}

function makeList(forms, orderIds) {
  const list = {
    forms,
    orderIds,
    replacedBy: null,
    contains: () => false,
    querySelectorAll: (sel) => {
      if (sel === "form") return forms;
      if (sel === "[data-order-id]") return orderIds.map((id) => ({ dataset: { orderId: id } }));
      if (sel === '[data-order-state="placed"]') return orderIds.map((id) => ({ dataset: { orderId: id } }));
      return [];
    },
    replaceWith(next) { list.replacedBy = next; },
  };
  return list;
}

const currentList = makeList([
  makeForm({
    action: "/dashboard/delivery/orders/o1/transition",
    to: "rejected",
    fields: [
      makeField({
        tagName: "SELECT",
        name: "reason_code",
        value: "suspected_fraud",
        options: [
          { value: "too_busy", defaultSelected: true },
          { value: "suspected_fraud", defaultSelected: false },
        ],
      }),
    ],
  }),
  makeForm({
    action: "/dashboard/delivery/orders/o1/refunds",
    fields: [
      makeField({ tagName: "INPUT", name: "amount", value: "12,50", defaultValue: "" }),
      makeField({
        tagName: "SELECT",
        name: "reason_code",
        value: "gone_option",
        options: [
          { value: "order_cancelled", defaultSelected: true },
          { value: "gone_option", defaultSelected: false },
        ],
      }),
    ],
  }),
], ["o1"]);

const nextList = makeList([
  makeForm({
    action: "/dashboard/delivery/orders/o1/transition",
    to: "rejected",
    fields: [
      makeField({
        tagName: "SELECT",
        name: "reason_code",
        value: "too_busy",
        options: [
          { value: "too_busy", defaultSelected: true },
          { value: "suspected_fraud", defaultSelected: false },
        ],
      }),
    ],
  }),
  makeForm({
    action: "/dashboard/delivery/orders/o1/refunds",
    fields: [
      makeField({ tagName: "INPUT", name: "amount", value: "", defaultValue: "" }),
      makeField({
        tagName: "SELECT",
        name: "reason_code",
        value: "order_cancelled",
        options: [
          { value: "order_cancelled", defaultSelected: true },
          { value: "other", defaultSelected: false },
        ],
      }),
    ],
  }),
], ["o1", "o2"]);

let triggerRefresh;
const context = {
  URL,
  Map,
  Set,
  Array,
  location: { href: "https://qr.example.test/dashboard/delivery/orders" },
  window: {
    setInterval(fn) { triggerRefresh = fn; },
  },
  document: {
    hidden: false,
    activeElement: { closest: () => null },
    documentElement: { lang: "pt-BR" },
    body: { classList: { contains: () => false } },
    addEventListener() {},
    querySelector: (sel) => (sel === "[data-delivery-orders]" ? currentList : null),
  },
  DOMParser: class {
    parseFromString() {
      return { querySelector: (sel) => (sel === "[data-delivery-orders]" ? nextList : null) };
    }
  },
  fetch: async () => ({
    status: 200,
    ok: true,
    redirected: false,
    headers: { get: () => '"etag-2"' },
    text: async () => "<div></div>",
  }),
};

vm.runInNewContext(source, context);
await triggerRefresh();

assert.equal(currentList.replacedBy, nextList, "list should refresh so new order o2 appears");
assert.equal(nextList.forms[0].querySelectorAll()[0].value, "suspected_fraud");
assert.equal(nextList.forms[1].querySelectorAll()[0].value, "12,50");
assert.equal(nextList.forms[1].querySelectorAll()[1].value, "order_cancelled", "missing option must not be copied");
console.log("delivery order center: ok");
