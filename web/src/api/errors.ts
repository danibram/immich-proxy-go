export class ApiError extends Error {
  constructor(
    public status: number,
    public body: string
  ) {
    super(`API Error ${status}: ${body}`);
    this.name = 'ApiError';
  }
}

export class UploadStalledError extends Error {
  constructor(detail: string) {
    super(`Upload stalled: ${detail}`);
    this.name = 'UploadStalledError';
  }
}

export class PasswordRequiredError extends Error {
  constructor() {
    super('Password required');
    this.name = 'PasswordRequiredError';
  }
}
