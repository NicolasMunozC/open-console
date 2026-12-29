<script>
  import { createProfileError, slugifyProfileId } from '../lib/profiles.js';

  let { onCreate, onCancel = () => {} } = $props();

  let name = $state('');
  let id = $state('');
  let home = $state('');
  let homeMode = $state(/** @type {'new' | 'existing'} */ ('new'));
  let idTouched = $state(false);
  let busy = $state(false);
  let error = $state(/** @type {{ field: string, title: string, body: string, detail?: string | null, code: string | null } | null} */ (null));

  /** @param {string} field @param {string} title @param {string} body */
  function clientError(field, title, body) {
    return { field, title, body, detail: null, code: null };
  }

  /** @param {Event} event */
  function onNameInput(event) {
    name = /** @type {HTMLInputElement} */ (event.currentTarget).value;
    if (!idTouched) id = slugifyProfileId(name);
    if (error) error = null;
  }

  /** @param {Event} event */
  function onIdInput(event) {
    const value = /** @type {HTMLInputElement} */ (event.currentTarget).value;
    if (!value.trim()) {
      idTouched = false;
      id = slugifyProfileId(name);
    } else {
      idTouched = true;
      id = value;
    }
    if (error) error = null;
  }

  /** @param {Event} event */
  function onHomeInput(event) {
    home = /** @type {HTMLInputElement} */ (event.currentTarget).value;
    if (error) error = null;
  }

  /** @param {'new' | 'existing'} mode */
  function setHomeMode(mode) {
    if (homeMode === mode) return;
    homeMode = mode;
    if (error) error = null;
  }

  /** @param {SubmitEvent} event */
  async function handleSubmit(event) {
    event.preventDefault();
    if (busy) return;
    const trimmedName = name.trim();
    const trimmedId = (id.trim() ? id : slugifyProfileId(name)).trim();
    const trimmedHome = home.trim();
    if (!trimmedName) {
      error = clientError('name', 'Escribe un nombre para el perfil', 'Se verá en la pantalla de perfiles de la consola.');
      return;
    }
    if (!trimmedId) {
      error = clientError(
        'id',
        'Escribe un identificador para el perfil',
        'Usa letras minúsculas, números, guiones o guiones bajos, empezando por letra o número.',
      );
      return;
    }
    if (homeMode === 'existing' && !trimmedHome) {
      error = clientError(
        'home',
        'Escribe la carpeta del perfil',
        'Debe ser una carpeta que ya exista en el PC, con su ruta completa.',
      );
      return;
    }
    busy = true;
    error = null;
    try {
      const payload =
        homeMode === 'existing'
          ? { name: trimmedName, id: trimmedId, home: trimmedHome }
          : { name: trimmedName, id: trimmedId };
      const result = await onCreate(payload);
      if (result && result.ok === false) {
        const mapped = createProfileError(result.error);
        error =
          homeMode === 'new' && mapped.field === 'home' ? { ...mapped, field: 'form' } : mapped;
      }
    } finally {
      busy = false;
    }
  }
</script>

<div class="panel create-panel">
  <h2>Nuevo perfil</h2>
  <p class="lede create-lede">
    Un perfil guarda las cuentas de Steam y las partidas de una persona o de un grupo. Cada perfil
    vive en su propia carpeta.
  </p>
  <form class="stack" onsubmit={handleSubmit} novalidate>
    <div class="field">
      <label for="profile-name">Nombre del perfil</label>
      <input
        class="input"
        id="profile-name"
        name="name"
        value={name}
        oninput={onNameInput}
        placeholder="Por ejemplo, Amigos"
        aria-describedby="profile-name-hint"
        aria-invalid={error?.field === 'name' ? 'true' : undefined}
        disabled={busy}
      />
      <div class="hint" id="profile-name-hint">
        Se verá en la pantalla de perfiles de la consola.
      </div>
      {#if error?.field === 'name'}
        <div class="field-error" role="alert">
          <span aria-hidden="true">!</span>
          <span>
            <strong>{error.title}.</strong> {error.body}
            {#if error.detail}
              <span class="error-detail">Detalle: {error.detail}</span>
            {/if}
            {#if error.code}<span class="error-code">Código: {error.code}</span>{/if}
          </span>
        </div>
      {/if}
    </div>

    <div class="field">
      <label for="profile-id">Identificador</label>
      <input
        class="input"
        id="profile-id"
        name="id"
        value={id}
        oninput={onIdInput}
        placeholder="Se crea a partir del nombre"
        aria-describedby="profile-id-hint"
        aria-invalid={error?.field === 'id' ? 'true' : undefined}
        disabled={busy}
      />
      <div class="hint" id="profile-id-hint">
        Letras minúsculas, números, guiones o guiones bajos; máximo 32 caracteres. Si lo dejas
        vacío se crea a partir del nombre.
      </div>
      {#if error?.field === 'id'}
        <div class="field-error" role="alert">
          <span aria-hidden="true">!</span>
          <span>
            <strong>{error.title}.</strong> {error.body}
            {#if error.detail}
              <span class="error-detail">Detalle: {error.detail}</span>
            {/if}
            {#if error.code}<span class="error-code">Código: {error.code}</span>{/if}
          </span>
        </div>
      {/if}
    </div>

    <fieldset class="field">
      <legend>Carpeta del perfil</legend>
      <label class="home-choice">
        <input
          type="radio"
          name="home-mode"
          value="new"
          checked={homeMode === 'new'}
          onchange={() => setHomeMode('new')}
          disabled={busy}
        />
        <span>Carpeta nueva (recomendado)</span>
      </label>
      <label class="home-choice">
        <input
          type="radio"
          name="home-mode"
          value="existing"
          checked={homeMode === 'existing'}
          onchange={() => setHomeMode('existing')}
          disabled={busy}
        />
        <span>Usar una carpeta que ya existe</span>
      </label>
      {#if homeMode === 'existing'}
        <label for="profile-home">Carpeta del perfil</label>
        <input
          class="input"
          id="profile-home"
          name="home"
          value={home}
          oninput={onHomeInput}
          placeholder="/home/tu-usuario/Perfiles/amigos"
          aria-describedby="profile-home-hint"
          aria-invalid={error?.field === 'home' ? 'true' : undefined}
          disabled={busy}
        />
        <div class="hint" id="profile-home-hint">
          Tiene que ser una carpeta que ya exista en el PC, con su ruta completa. El servicio la
          registra tal cual: no la mueve y no borra su contenido.
        </div>
        {#if error?.field === 'home'}
          <div class="field-error" role="alert">
            <span aria-hidden="true">!</span>
            <span>
              <strong>{error.title}.</strong> {error.body}
              {#if error.detail}
                <span class="error-detail">Detalle: {error.detail}</span>
              {/if}
              {#if error.code}<span class="error-code">Código: {error.code}</span>{/if}
            </span>
          </div>
        {/if}
      {:else}
        <div class="hint" id="profile-home-hint">
          El servicio crea una carpeta nueva y privada para el perfil dentro de su carpeta de datos.
          Si esa carpeta ya existe y está vacía, la reutiliza; si tiene datos, no la usa.
        </div>
      {/if}
    </fieldset>

    {#if error?.field === 'form'}
      <div class="field-error form-error" role="alert">
        <span aria-hidden="true">!</span>
        <span>
          <strong>{error.title}.</strong> {error.body}
          {#if error.detail}
            <span class="error-detail">Detalle: {error.detail}</span>
          {/if}
          {#if error.code}<span class="error-code">Código: {error.code}</span>{/if}
        </span>
      </div>
    {/if}

    <div class="btn-row">
      <button type="submit" class="btn primary" disabled={busy} aria-busy={busy ? 'true' : undefined}>
        {busy ? 'Creando perfil…' : 'Crear perfil'}
      </button>
      <button type="button" class="btn" disabled={busy} onclick={() => onCancel()}>Cancelar</button>
    </div>
  </form>
</div>
