/**
 * A Server-Sent Events client implementation using fetch API.
 * Supports custom headers, POST requests, and is non-blocking.
 */
export class SSESession {
  /**
   * Creates and connects a new SSESession instance.
   * @param url The URL to connect to
   * @param options Configuration options
   * @returns A new connected SSESession instance
   */
  static async from(
    url: string,
    options: Partial<SSESessionOptions> = {},
  ): Promise<SSESession> {
    const client = new SSESession(url, options);
    await client.connect();
    return client;
  }

  // State.
  private url: string;
  private controller: AbortController;

  // The state of this.connected is only updated inside the connect method.
  // connect ensures it is false before beginning, and it will only be set to false as a result of the request throwing, either by error or abort.
  // This ensures that it will not call connect again until the previous connection is fully closed to avoid race conditions.
  private connected: boolean = false;
  private visibilityChangeHandler: ((event: Event) => void) | null = null;
  protected options: SSESessionOptions;
  protected messageBuffer: Uint8Array = new Uint8Array();

  // Keep track of the current reconnection attempt to use for exponential backoff.
  // Updated in attemptReconnect and then reset in connect. connect will not be run concurrently with itself and allows us to prevent race conditions.
  protected currentAttempt: number = 0;

  // Text decoders and encoders for parsing the message buffer.
  private textDecoder: TextDecoder = new TextDecoder();
  private textEncoder: TextEncoder = new TextEncoder();

  /**
   * Creates a new SSESession instance.
   * @param url The URL to connect to
   * @param options Configuration options
   */
  constructor(url: string, options: Partial<SSESessionOptions> = {}) {
    this.url = url;
    this.options = {
      // Use default fetch function.
      fetch: (...args) => fetch(...args),
      method: 'GET',
      headers: {
        Accept: 'text/event-stream',
        'Cache-Control': 'no-cache',
      },
      onConnected: () => {},
      onMessage: () => {},
      onError: (error) => console.error('SSESession error:', error),
      onDisconnected: () => {},

      // Reconnection options
      attemptReconnect: true,
      retryDelay: 1000,
      persistent: false,
      ...options,
    };
    this.controller = new AbortController();

    // Set up visibility change handling if in mobile browser environment
    if (typeof document !== 'undefined') {
      this.visibilityChangeHandler = this.handleVisibilityChange.bind(this);
      document.addEventListener(
        'visibilitychange',
        this.visibilityChangeHandler,
      );
    }
  }

  /**
   * Connects to the SSE endpoint.
   */
  async connect(): Promise<void> {
    if (this.connected) return;

    this.connected = true;
    const abortController = new AbortController();
    this.controller = abortController;

    const { method, headers, body } = this.options;

    const fetchOptions: RequestInit = {
      method,
      headers,
      body,
      signal: this.controller.signal,
      cache: 'no-store',
    };

    // Using a regular Promise executor (not async)
    return new Promise((resolve, reject) => {
      // Move the async logic inside a separate function
      const establishConnection = async () => {
        try {
          // Fetch from the provided URL using our fetch function.
          const response = await this.options.fetch(this.url, fetchOptions);

          if (!response.ok) {
            throw new Error(`HTTP error! Status: ${response.status}`);
          }

          if (!response.body) {
            throw new Error('Response body is null');
          }

          // Reset the current attempt.
          this.currentAttempt = 0;

          // Call the onConnected callback.
          this.options.onConnected();

          const reader = response.body.getReader();

          // Start the read here so we can resolve and then start handling the stream
          // We will await this at the start of the loop, and redeclare it at the end of each loop iteration
          let readPromise = reader.read();

          // Resolve before starting the loop so that we can start performing other actions
          // Keep this out of the loop to avoid flags or `already resolved` errors.
          resolve();

          while (true) {
            const { done, value } = await readPromise;

            if (done) {
              this.connected = false;

              // Call the onDisconnected callback.
              this.handleCallback(this.options.onDisconnected, undefined);

              // If the connection was closed by the server, we want to attempt a reconnect.
              if (this.options.persistent) {
                await this.attemptReconnect();
              }

              break;
            }

            // Decode and parse the chunk
            const events = this.parseEvents(value);

            // Handle each complete event
            for (const event of events) {
              if (this.options.onMessage) {
                this.handleCallback(this.options.onMessage, event);
              }
            }

            // Start reading the next chunk
            readPromise = reader.read();
          }
        } catch (error) {
          this.connected = false;

          // Call the onDisconnected callback.
          this.handleCallback(this.options.onDisconnected, error);

          // If the connection was aborted using the controller, we don't need to attempt a reconnect or call onError.
          if (abortController.signal.aborted) {
            return;
          }

          // Call the onError callback.
          // NOTE: we dont use the handleCallback here because it would result in 2 error callbacks.
          try {
            this.options.onError(error);
          } catch (error) {
            console.log(`SSE Session: onError callback error:`, error);
          }

          // Attempt to reconnect if enabled
          if (this.options.attemptReconnect) {
            return await this.attemptReconnect();
          }

          // Reject the promise
          reject(error);
        }
      };

      // Execute the async function
      establishConnection();
    });
  }

  protected parseEvents(chunk: Uint8Array): SSEvent[] {
    // Append new chunk to existing buffer
    this.messageBuffer = new Uint8Array([...this.messageBuffer, ...chunk]);

    const events: SSEvent[] = [];
    const lines = this.textDecoder
      .decode(this.messageBuffer)
      .split(/\r\n|\r|\n/);

    let currentEvent: Partial<SSEvent> = {};
    let completeEventCount = 0;

    // Iterate over the lines to find complete events
    for (let i = 0; i < lines.length; i++) {
      const line = lines[i];

      // Empty line signals the end of an event
      if (line === '') {
        if (currentEvent.data) {
          // Remove trailing newline if present
          currentEvent.data = currentEvent.data.replace(/\n$/, '');
          events.push(currentEvent as SSEvent);
          currentEvent = {};
          completeEventCount = i + 1;
        }
        continue;
      }

      // Parse field: value format
      const colonIndex = line.indexOf(':');
      if (colonIndex === -1) continue;

      const field = line.slice(0, colonIndex);
      // Skip initial space after colon if present
      const valueStartIndex =
        colonIndex + 1 + (line[colonIndex + 1] === ' ' ? 1 : 0);
      const value = line.slice(valueStartIndex);

      if (field === 'data') {
        currentEvent.data = currentEvent.data
          ? currentEvent.data + '\n' + value
          : value;
      } else if (field === 'event') {
        currentEvent.event = value;
      } else if (field === 'id') {
        currentEvent.id = value;
      } else if (field === 'retry') {
        const retryMs = parseInt(value, 10);
        if (!isNaN(retryMs)) {
          currentEvent.retry = retryMs;
        }
      }
    }

    // Store the remainder of the buffer for the next chunk
    const remainder = lines.slice(completeEventCount).join('\n');
    this.messageBuffer = this.textEncoder.encode(remainder);

    return events;
  }

  /**
   * Attempts to reconnect to the SSE endpoint.
   * @returns void
   */
  protected attemptReconnect(): void {
    // Don't attempt to reconnect if it's not enabled or if we are already connected
    if (!this.options.attemptReconnect || this.connected) return;

    // Exponential backoff with a maximum of 10 seconds
    this.currentAttempt++;
    const delay = Math.min(
      this.options.retryDelay * Math.pow(1.3, this.currentAttempt - 1),
      10000,
    );
    console.log(`Attempting to reconnect in ${delay}ms`);

    setTimeout(async () => {
      await this.connect();
    }, delay);
  }

  /**
   * Override the onMessage callback.
   *
   * @param onMessage The callback to set.
   */
  setOnMessage(onMessage: (event: SSEvent) => void): void {
    this.options.onMessage = onMessage;
  }

  /**
   * Closes the SSE connection and cleans up event listeners.
   *
   * This calls the abortController attached to the fetch request, causing our fetch request to throw inside of `connect`s read-loop.
   * The catch statement in `connect` handles updating the current connection state to false once it's disconnected.
   * This allows us to keep the connection state contained in a single place and avoid race conditions.
   */
  close(): void {
    // Clean up everything including the visibility handler
    this.cleanupCurrentConnection();

    // Remove the visibility handler (This is only required on browsers)
    if (this.visibilityChangeHandler && typeof document !== 'undefined') {
      document.removeEventListener(
        'visibilitychange',
        this.visibilityChangeHandler,
      );
      this.visibilityChangeHandler = null;
    }
  }

  /**
   * Checks if the client is currently connected.
   * @returns Whether the client is connected
   */
  isConnected(): boolean {
    return this.connected;
  }

  /**
   * Handles visibility change events in the browser.
   */
  private async handleVisibilityChange(): Promise<void> {
    // When going to background, close the current connection cleanly
    // This allows us to reconnect mobile devices when they come back after leaving the tab or browser app.
    if (document.visibilityState === 'hidden') {
      this.cleanupCurrentConnection();
    }

    // When coming back to foreground, attempt to reconnect if not connected
    if (document.visibilityState === 'visible' && !this.connected) {
      await this.attemptReconnect();
    }
  }

  /**
   * Cleans up the current connection without triggering reconnection.
   */
  private cleanupCurrentConnection(): void {
    this.controller.abort();
  }

  private handleCallback<T>(callback: (args: T) => void, args: T): void {
    try {
      callback(args);
    } catch (error) {
      try {
        this.options.onError(error);
      } catch (error) {
        console.log(`SSE Session: onError callback error:`, error);
      }
    }
  }
}

/**
 * Configuration options for the SSESession.
 */
export interface SSESessionOptions {
  /**
   * The fetch function to use.
   *
   * NOTE: This is compatible with Browser/Node's native "fetcH" function.
   *       We use this in place of "typeof fetch" so that we can accept non-standard URLs ("url" is a "string" here).
   *       For example, a LibP2P adapter might not use a standardized URL format (and might only include "path").
   *       This would cause a type error as native fetch expects type "URL".
   */
  fetch: (url: string, options: RequestInit) => Promise<Response>;

  /**
   * HTTP method to use (GET or POST).
   */
  method: 'GET' | 'POST';

  /**
   * HTTP headers to send with the request.
   */
  headers?: Record<string, string>;

  /**
   * Body to send with POST requests.
   */
  body?: string | FormData | URLSearchParams;

  /**
   * Called when the connection is established.
   */
  onConnected: () => void;

  /**
   * Called when a message is received.
   */
  onMessage: (event: SSEvent) => void;

  /**
   * Called when an error occurs.
   */
  onError: (error: unknown) => void;

  /**
   * Called when the connection is closed.
   */
  onDisconnected: () => void;

  /**
   * Whether to attempt to reconnect.
   */
  attemptReconnect: boolean;

  /**
   * The delay in milliseconds between reconnection attempts.
   */
  retryDelay: number;

  /**
   * Whether to reconnect when the session is terminated by the server.
   */
  persistent: boolean;
}

/**
 * Represents a Server-Sent Event.
 */
export interface SSEvent {
  /**
   * Event data.
   */
  data: string;

  /**
   * Event type.
   */
  event?: string;

  /**
   * Event ID.
   */
  id?: string;

  /**
   * Reconnection time in milliseconds.
   */
  retry?: number;
}
