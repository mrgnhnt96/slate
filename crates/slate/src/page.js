// Reads a web view's page as accessibility nodes, for Slate's tree. Slate runs
// it in WebKit's default client world, apart from the page's own scripts, so
// it runs even when the page's JavaScript is off and the page can't change
// what it finds. It answers a JSON string:
//
//   {"title": "…", "nodes": [{"i": 0, "role": "Link", "mac": "Link", "x": …,
//     "children": [ … ]}, …]}
//
// with frames in CSS pixels from the web view's top left. It keeps the
// elements it found in `globalThis.slatePage`, where `i` indexes them, so a
// press, focus or value can reach the same element afterwards.
(() => {
  const LIMIT = 5000;
  const PICKED = [
    'a[href]', 'button', 'summary', 'details', 'input:not([type=hidden])', 'textarea', 'select', 'option', 'img[alt]',
    'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'dialog', '[role]', '[tabindex]', '[id]', '[aria-label]', '[onclick]',
    '[contenteditable=""]', '[contenteditable=true]',
  ].join(',');
  const SKIPPED = new Set(['SCRIPT', 'STYLE', 'TEMPLATE', 'NOSCRIPT', 'HEAD', 'META', 'LINK', 'TITLE']);
  // An ARIA role as AccessKit names it, then as macOS does without its AX.
  const ROLES = {
    article: ['Article', 'Group'], button: ['Button', 'Button'], cell: ['Cell', 'Cell'],
    checkbox: ['CheckBox', 'CheckBox'], combobox: ['ComboBox', 'PopUpButton'], details: ['Details', 'Group'],
    dialog: ['Dialog', 'Group'], gridcell: ['GridCell', 'Cell'], group: ['Group', 'Group'],
    heading: ['Heading', 'Heading'], img: ['Image', 'Image'], image: ['Image', 'Image'], link: ['Link', 'Link'],
    list: ['List', 'List'], listbox: ['ListBox', 'List'], listitem: ['ListItem', 'Group'],
    menu: ['Menu', 'Menu'], menubar: ['MenuBar', 'MenuBar'], menuitem: ['MenuItem', 'MenuItem'],
    menuitemcheckbox: ['MenuItemCheckBox', 'MenuItem'], menuitemradio: ['MenuItemRadio', 'MenuItem'],
    navigation: ['Navigation', 'Group'], option: ['ListBoxOption', 'StaticText'],
    progressbar: ['ProgressIndicator', 'ProgressIndicator'], radio: ['RadioButton', 'RadioButton'],
    region: ['Region', 'Group'], row: ['Row', 'Row'], searchbox: ['SearchInput', 'TextField'],
    slider: ['Slider', 'Slider'], spinbutton: ['SpinButton', 'Incrementor'], switch: ['Switch', 'CheckBox'],
    tab: ['Tab', 'RadioButton'], tablist: ['TabList', 'TabGroup'], tabpanel: ['TabPanel', 'Group'],
    textbox: ['TextInput', 'TextField'], toolbar: ['Toolbar', 'Toolbar'], tree: ['Tree', 'Outline'],
    treeitem: ['TreeItem', 'Row'],
  };
  const PRESSED = new Set([
    'Button', 'Link', 'DisclosureTriangle', 'CheckBox', 'RadioButton', 'Switch', 'Tab', 'MenuItem',
    'MenuItemCheckBox', 'MenuItemRadio', 'ListBoxOption', 'TreeItem',
  ]);
  // Roles whose label is the text inside them.
  const NAMED_BY_TEXT = new Set([
    'Button', 'Link', 'DisclosureTriangle', 'Heading', 'Tab', 'MenuItem', 'MenuItemCheckBox', 'MenuItemRadio',
    'ListBoxOption', 'Cell', 'GridCell', 'TreeItem', 'ListItem', 'CheckBox', 'RadioButton', 'Switch',
  ]);
  const TYPED = new Set(['', 'text', 'email', 'url', 'tel', 'number', 'search', 'password', 'date', 'time']);

  const squash = (text) => (text || '').replace(/\s+/g, ' ').trim().slice(0, 500);
  // What it reads: the text as drawn, or, for one that isn't drawn, all of it.
  const textOf = (el) => squash(el.innerText) || squash(el.textContent);

  function implicitRole(el) {
    const tag = el.tagName;
    if (tag === 'A') return 'link';
    if (tag === 'BUTTON') return 'button';
    if (tag === 'SUMMARY') return 'summary';
    if (tag === 'DETAILS') return 'details';
    if (tag === 'TEXTAREA') return 'textarea';
    if (tag === 'SELECT') return el.multiple || el.size > 1 ? 'listbox' : 'combobox';
    if (tag === 'OPTION') return 'option';
    if (tag === 'IMG') return 'img';
    if (tag === 'DIALOG') return 'dialog';
    if (/^H[1-6]$/.test(tag)) return 'heading';
    if (tag === 'INPUT') {
      const type = (el.getAttribute('type') || '').toLowerCase();
      if (['button', 'submit', 'reset', 'image'].includes(type)) return 'button';
      if (type === 'checkbox') return 'checkbox';
      if (type === 'radio') return 'radio';
      if (type === 'range') return 'slider';
      if (type === 'search') return 'searchbox';
      if (type === 'password') return 'password';
      return 'textbox';
    }
    return '';
  }

  function roles(el) {
    const aria = (el.getAttribute('role') || '').trim().split(/\s+/)[0].toLowerCase();
    if (ROLES[aria]) return ROLES[aria];
    const implicit = implicitRole(el);
    if (implicit === 'summary') return ['DisclosureTriangle', 'DisclosureTriangle'];
    if (implicit === 'textarea') return ['MultilineTextInput', 'TextArea'];
    if (implicit === 'password') return ['PasswordInput', 'TextField'];
    if (ROLES[implicit]) return ROLES[implicit];
    return ['GenericContainer', 'Group'];
  }

  function labelOf(el, role, leaf) {
    const aria = el.getAttribute('aria-label');
    if (aria && aria.trim()) return squash(aria);
    const by = el.getAttribute('aria-labelledby');
    if (by) {
      const root = el.getRootNode();
      const text = by.split(/\s+/).map((id) => root.getElementById?.(id) || document.getElementById(id))
        .filter(Boolean).map(textOf).join(' ');
      if (text.trim()) return squash(text);
    }
    if (el.tagName === 'IMG') return squash(el.alt);
    if (el.tagName === 'INPUT' && ['button', 'submit', 'reset'].includes(el.type)) return squash(el.value);
    if (el.labels && el.labels.length) return squash([...el.labels].map(textOf).join(' '));
    if (el.placeholder) return squash(el.placeholder);
    if (el.title) return squash(el.title);
    if (NAMED_BY_TEXT.has(role) || leaf) return textOf(el);
    return '';
  }

  function valueOf(el) {
    if (el.tagName === 'SELECT') return squash(el.selectedOptions[0]?.text ?? '');
    if (el.tagName === 'TEXTAREA') return el.value;
    if (el.tagName === 'INPUT' && (TYPED.has(el.type) || el.type === 'range')) return el.value;
    if (el.isContentEditable && el.getAttribute('contenteditable') !== null) return textOf(el);
    return null;
  }

  const ariaBool = (el, name) => {
    const value = el.getAttribute(name);
    return value === 'true' ? true : value === 'false' ? false : null;
  };

  // Whether the element and all inside it are gone: not laid out (display
  // none, or in a closed details, whose content WebKit skips), or kept from
  // a screen reader. A `display: contents` element has no box of its own,
  // but what's in it shows.
  function gone(el) {
    if (el.getAttribute('aria-hidden') === 'true' || el.inert) return true;
    const shows = el.checkVisibility ? el.checkVisibility() : el.getClientRects().length > 0;
    return !shows && getComputedStyle(el).display !== 'contents';
  }

  let active = document.activeElement;
  while (active && active.shadowRoot && active.shadowRoot.activeElement) active = active.shadowRoot.activeElement;

  const picked = [];
  // Walks the children of a node, open shadow roots first (that's what a host
  // shows), adding what it picks under `into`.
  function walk(parent, into, hidden) {
    const children = parent.shadowRoot ? [...parent.shadowRoot.children, ...parent.children] : [...parent.children];
    for (const el of children) {
      if (picked.length >= LIMIT) return;
      if (SKIPPED.has(el.tagName)) continue;
      const hides = hidden || gone(el);
      if (!el.matches(PICKED)) {
        walk(el, into, hides);
        continue;
      }
      const [role, mac] = roles(el);
      const node = { i: picked.length, role, mac, children: [] };
      picked.push(el);
      walk(el, node.children, hides);
      const rect = el.getBoundingClientRect();
      Object.assign(node, { x: rect.x, y: rect.y, width: rect.width, height: rect.height });
      if (el.id) node.id = el.id;
      const label = labelOf(el, role, node.children.length === 0);
      if (label) node.label = label;
      const value = valueOf(el);
      if (value !== null) node.value = value;
      if (el.tagName === 'INPUT' && ['checkbox', 'radio'].includes(el.type)) node.checked = el.checked;
      else if (ariaBool(el, 'aria-checked') !== null) node.checked = ariaBool(el, 'aria-checked');
      if (el.tagName === 'OPTION') node.selected = el.selected;
      else if (ariaBool(el, 'aria-selected') !== null) node.selected = ariaBool(el, 'aria-selected');
      if (el.tagName === 'DETAILS') node.expanded = el.open;
      else if (el.tagName === 'SUMMARY' && el.parentElement?.tagName === 'DETAILS') {
        node.expanded = el.parentElement.open;
      } else if (ariaBool(el, 'aria-expanded') !== null) node.expanded = ariaBool(el, 'aria-expanded');
      if (ariaBool(el, 'aria-busy') !== null) node.busy = ariaBool(el, 'aria-busy');
      // aria-invalid and aria-current also take words (spelling, page):
      // any but false is on.
      for (const [name, field] of [['aria-invalid', 'invalid'], ['aria-current', 'current']]) {
        const value = el.getAttribute(name);
        if (value !== null && value !== '') node[field] = value !== 'false';
      }
      node.enabled = !el.matches(':disabled') && el.getAttribute('aria-disabled') !== 'true';
      node.focused = el === active;
      node.hidden = hides || getComputedStyle(el).visibility !== 'visible';
      const actions = [];
      if (PRESSED.has(role) || el.hasAttribute('onclick')) actions.push('press');
      if (el.tabIndex >= 0 || el.hasAttribute('tabindex') || el.isContentEditable) actions.push('focus');
      const field = ['TEXTAREA', 'SELECT'].includes(el.tagName)
        || el.tagName === 'INPUT' && (TYPED.has(el.type) || el.type === 'range');
      if (field && !el.readOnly) actions.push('set_value');
      node.actions = actions;
      into.push(node);
    }
  }

  const nodes = [];
  if (document.body) walk(document.body, nodes, false);
  globalThis.slatePage = picked;
  return JSON.stringify({ title: document.title || '', nodes });
})()
