(() => {
  const left = document.querySelector(".left-buttons");
  if (!left) return;
  const root = typeof path_to_root === "string" ? path_to_root : "";
  const homeHref = `${root}../../`;
  const docsHref = `${root}../`;
  const buildHref = `${root}../../build/`;
  const links = document.createElement("span");
  links.innerHTML =
    `<a class="icon-button fstart-home" href="${homeHref}" title="fstart home" aria-label="fstart home">` +
    '<svg class="home-crab" viewBox="0 0 136 128" fill="none" aria-hidden="true">' +
    '<g stroke="currentColor" stroke-width="5" stroke-linecap="round" stroke-linejoin="round">' +
    '<path d="M46 48H90L100 58V78L90 88H46L36 78V58Z"/>' +
    '<path d="M54 48V36M82 48V36"/>' +
    '<path d="M36 60H30L18 48V36M100 60H106L118 48V36"/>' +
    '<path d="M8 16V26L18 36L28 26V16M108 16V26L118 36L128 26V16"/>' +
    '<path d="M36 68H18L10 76M36 78L18 96M46 88L31 103M54 88V102L50 106"/>' +
    '<path d="M100 68H118L126 76M100 78L118 96M90 88L105 103M82 88V102L86 106"/>' +
    '</g>' +
    '<path d="M57 78V64L63 58H78M57 69H74" stroke="currentColor" stroke-width="4" stroke-linecap="round" stroke-linejoin="round"/>' +
    '<g stroke="currentColor" stroke-width="3.5">' +
    '<circle cx="54" cy="31" r="4.5"/><circle cx="82" cy="31" r="4.5"/>' +
    '<circle cx="8" cy="11" r="4.5"/><circle cx="28" cy="11" r="4.5"/>' +
    '<circle cx="108" cy="11" r="4.5"/><circle cx="128" cy="11" r="4.5"/>' +
    '<circle cx="7" cy="79" r="4.5"/><circle cx="15" cy="99" r="4.5"/>' +
    '<circle cx="28" cy="106" r="4.5"/><circle cx="47" cy="109" r="4.5"/>' +
    '<circle cx="129" cy="79" r="4.5"/><circle cx="121" cy="99" r="4.5"/>' +
    '<circle cx="108" cy="106" r="4.5"/><circle cx="89" cy="109" r="4.5"/>' +
    '</g></svg></a>' +
    `<a class="icon-button fstart-docs" href="${docsHref}">Docs</a>` +
    `<a class="icon-button fstart-docs" href="${buildHref}">Assembler</a>`;
  while (links.lastChild) left.insertBefore(links.lastChild, left.firstChild);
})();
