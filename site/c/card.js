"use strict";

const alphabet = "qpzry9x8gf2tvdw0s3jn54khce6mua7l";
const generators = [0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3];
const cardPage = "https://danilagrinrus.github.io/GrinSight/c/";

function checkedBech32(value, prefixes) {
  if (!/^[A-Za-z0-9]+$/.test(value)) return null;
  const lower = value.toLowerCase();
  if (value !== lower && value !== value.toUpperCase()) return null;
  const separator = lower.lastIndexOf("1");
  const prefix = lower.slice(0, separator);
  const words = Array.from(lower.slice(separator + 1), letter => alphabet.indexOf(letter));
  if (!prefixes.includes(prefix) || words.length !== 58 || words.includes(-1) || (words[51] & 15) !== 0) {
    return null;
  }

  const codes = Array.from(prefix, letter => letter.charCodeAt(0));
  let checksum = 1;
  for (const word of [...codes.map(code => code >> 5), 0, ...codes.map(code => code & 31), ...words]) {
    const high = checksum >>> 25;
    checksum = ((checksum & 0x1ffffff) << 5) ^ word;
    for (let bit = 0; bit < generators.length; bit += 1) {
      if ((high >>> bit) & 1) checksum ^= generators[bit];
    }
  }
  return checksum === 1 ? lower : null;
}

function parseCard(hash) {
  if (!hash.startsWith("#") || hash.length > 1025 || /[^!-~]/.test(hash) || hash.indexOf("#", 1) !== -1) return null;
  const fields = new Map();
  for (const pair of hash.slice(1).split("&")) {
    const separator = pair.indexOf("=");
    if (separator !== 1) return null;
    const key = pair[0];
    if (!"vnka".includes(key) || fields.has(key)) return null;
    try {
      fields.set(key, decodeURIComponent(pair.slice(2).replaceAll("+", " ")));
    } catch {
      return null;
    }
  }

  const name = fields.get("n");
  const key = checkedBech32(fields.get("k") ?? "", ["npub"]);
  const address = fields.has("a") ? checkedBech32(fields.get("a"), ["grin", "tgrin"]) : "";
  if (fields.get("v") !== "1" || !name?.trim() || Array.from(name).length > 40 || /[\p{Cc}\u2028\u2029]/u.test(name)
      || !key || address === null) {
    return null;
  }

  const displayName = name.replaceAll(/[\p{Cf}\u034f\u115f\u1160\u17b4\u17b5\u180b-\u180f\u3164\uffa0]/gu, "")
    .replaceAll(/\s+/gu, " ").trim();
  if (!displayName) return null;
  const query = new URLSearchParams({ v: "1", n: name, k: key });
  if (address) query.set("a", address);
  return { name: displayName, key, address, query: query.toString() };
}

const strings = {
  en: {
    title: "GrinSight contact card",
    invalid: "This contact card is missing or invalid.",
    "key-label": "Messaging key",
    "address-label": "Grin address",
    verify: "Check the six-word phrase with the contact after adding them.",
    open: "Open in GrinSight",
    copy: "Copy contact card",
    download: "Download GrinSight",
    copied: "Contact card copied.",
    copyFailed: "Copy the link from your browser’s address bar.",
  },
  ru: {
    title: "Визитка GrinSight",
    invalid: "Визитка отсутствует или в ссылке ошибка.",
    "key-label": "Ключ сообщений",
    "address-label": "Адрес Grin",
    verify: "Добавив контакт, сверьте с ним контрольную фразу из шести слов.",
    open: "Открыть в GrinSight",
    copy: "Скопировать визитку",
    download: "Скачать GrinSight",
    copied: "Визитка скопирована.",
    copyFailed: "Скопируйте ссылку из адресной строки браузера.",
  },
};

const element = id => document.getElementById(id);
let language = navigator.language.toLowerCase().split("-")[0] === "ru" ? "ru" : "en";
let card = null;

function render() {
  const copy = strings[language];
  document.documentElement.lang = language;
  document.title = copy.title;
  const alternate = language === "ru" ? "en" : "ru";
  element("language").lang = alternate;
  element("language").textContent = alternate.toUpperCase();
  element("language").setAttribute("aria-label", alternate === "en" ? "English" : "Русский");

  for (const id of ["invalid", "key-label", "address-label", "verify", "open", "copy", "download"]) {
    element(id).textContent = copy[id];
  }
  element("name").textContent = card?.name ?? copy.title;
  element("invalid").hidden = Boolean(card);
  for (const id of ["details", "verify", "open", "copy"]) element(id).hidden = !card;
  element("open").removeAttribute("href");
  if (card) {
    element("key").textContent = card.key;
    element("address").textContent = card.address;
    element("address").hidden = element("address-label").hidden = !card.address;
    element("open").href = `grinsight:contact?${card.query}`;
  }
  element("copy-status").textContent = "";
}

function loadCard() {
  card = parseCard(location.hash);
  render();
}

element("language").addEventListener("click", () => {
  language = language === "ru" ? "en" : "ru";
  render();
});
element("copy").addEventListener("click", async () => {
  const copiedCard = card;
  if (!copiedCard) return;
  let result;
  try {
    await navigator.clipboard.writeText(`${cardPage}#${copiedCard.query}`);
    result = "copied";
  } catch {
    result = "copyFailed";
  }
  if (card === copiedCard) element("copy-status").textContent = strings[language][result];
});
window.addEventListener("hashchange", loadCard);
loadCard();
