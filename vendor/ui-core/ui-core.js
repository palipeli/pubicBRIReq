export class IntoUnderlyingByteSource {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        IntoUnderlyingByteSourceFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_intounderlyingbytesource_free(ptr, 0);
    }
    /**
     * @returns {number}
     */
    get autoAllocateChunkSize() {
        const ret = wasm.intounderlyingbytesource_autoAllocateChunkSize(this.__wbg_ptr);
        return ret >>> 0;
    }
    cancel() {
        const ptr = this.__destroy_into_raw();
        wasm.intounderlyingbytesource_cancel(ptr);
    }
    /**
     * @param {ReadableByteStreamController} controller
     * @returns {Promise<any>}
     */
    pull(controller) {
        const ret = wasm.intounderlyingbytesource_pull(this.__wbg_ptr, controller);
        return ret;
    }
    /**
     * @param {ReadableByteStreamController} controller
     */
    start(controller) {
        wasm.intounderlyingbytesource_start(this.__wbg_ptr, controller);
    }
    /**
     * @returns {ReadableStreamType}
     */
    get type() {
        const ret = wasm.intounderlyingbytesource_type(this.__wbg_ptr);
        return __wbindgen_enum_ReadableStreamType[ret];
    }
}
if (Symbol.dispose) IntoUnderlyingByteSource.prototype[Symbol.dispose] = IntoUnderlyingByteSource.prototype.free;

export class IntoUnderlyingSink {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        IntoUnderlyingSinkFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_intounderlyingsink_free(ptr, 0);
    }
    /**
     * @param {any} reason
     * @returns {Promise<any>}
     */
    abort(reason) {
        const ptr = this.__destroy_into_raw();
        const ret = wasm.intounderlyingsink_abort(ptr, reason);
        return ret;
    }
    /**
     * @returns {Promise<any>}
     */
    close() {
        const ptr = this.__destroy_into_raw();
        const ret = wasm.intounderlyingsink_close(ptr);
        return ret;
    }
    /**
     * @param {any} chunk
     * @returns {Promise<any>}
     */
    write(chunk) {
        const ret = wasm.intounderlyingsink_write(this.__wbg_ptr, chunk);
        return ret;
    }
}
if (Symbol.dispose) IntoUnderlyingSink.prototype[Symbol.dispose] = IntoUnderlyingSink.prototype.free;

export class IntoUnderlyingSource {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        IntoUnderlyingSourceFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_intounderlyingsource_free(ptr, 0);
    }
    cancel() {
        const ptr = this.__destroy_into_raw();
        wasm.intounderlyingsource_cancel(ptr);
    }
    /**
     * @param {ReadableStreamDefaultController} controller
     * @returns {Promise<any>}
     */
    pull(controller) {
        const ret = wasm.intounderlyingsource_pull(this.__wbg_ptr, controller);
        return ret;
    }
}
if (Symbol.dispose) IntoUnderlyingSource.prototype[Symbol.dispose] = IntoUnderlyingSource.prototype.free;

/**
 * Whether the core should be instantiated with shared memory.
 * @returns {boolean}
 */
export function canShare() {
    const ret = wasm.canShare();
    return ret !== 0;
}

/**
 * Set the worker script URL and the page hooks (`ensureSofaIr`,
 * `ensureRoomSectors`, `resample`, `fetchNpy`, `forgetNpy`, `warn`).
 * @param {string} worker_url
 * @param {any} hooks
 */
export function configure(worker_url, hooks) {
    const ptr0 = passStringToWasm0(worker_url, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.configure(ptr0, len0, hooks);
    if (ret[1]) {
        throw takeFromExternrefTable0(ret[0]);
    }
}

/**
 * Forget what EQ and gain edits reuse (for tests).
 */
export function dropEdits() {
    wasm.dropEdits();
}

/**
 * Forget the last generation's results, so the next one rebuilds them.
 */
export function dropReuse() {
    wasm.dropReuse();
}

/**
 * Whether generations use WebGPU (for tests and benchmarks).
 * @returns {boolean}
 */
export function gpuReady() {
    const ret = wasm.gpuReady();
    return ret !== 0;
}

/**
 * A copy of the HRIR grid [25][72][2][256] of a listener.
 * @param {any} sofa
 * @param {any} opts
 * @returns {Promise<any>}
 */
export function gridFlat(sofa, opts) {
    const ret = wasm.gridFlat(sofa, opts);
    return ret;
}

/**
 * BS.1770 integrated loudness, measured in a worker.
 * @param {any} channels
 * @param {number} fs
 * @returns {Promise<number>}
 */
export function lufs(channels, fs) {
    const ret = wasm.lufs(channels, fs);
    return ret;
}

export function prewarm() {
    const ret = wasm.prewarm();
    if (ret[1]) {
        throw takeFromExternrefTable0(ret[0]);
    }
}

/**
 * Free what is only kept to make the next generation fast, WebGPU and idle
 * workers included. The listener's grid stays (`release_grid`).
 */
export function releaseCaches() {
    wasm.releaseCaches();
}

/**
 * End idle workers and WebGPU, about 60 MB. What edits of the last generation
 * reuse stays; the next generation starts them again.
 */
export function releaseHelpers() {
    wasm.releaseHelpers();
}

/**
 * The main-thread ash-core instance, and its compiled module for the workers.
 * @param {any} exports
 * @param {any} module
 */
export function setCore(exports, module) {
    const ret = wasm.setCore(exports, module);
    if (ret[1]) {
        throw takeFromExternrefTable0(ret[0]);
    }
}

/**
 * The ash-core module with its memory declared shared.
 * @param {Uint8Array} module
 * @returns {Uint8Array}
 */
export function sharedMemoryModule(module) {
    const ret = wasm.sharedMemoryModule(module);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return takeFromExternrefTable0(ret[0]);
}

/**
 * Copy freshly loaded datasets into the shared memory ahead of a generation.
 * @param {any} room
 * @param {any} sofa
 */
export function stageSources(room, sofa) {
    const ret = wasm.stageSources(room, sofa);
    if (ret[1]) {
        throw takeFromExternrefTable0(ret[0]);
    }
}

/**
 * Set up WebGPU when the page is next idle. Its device and upload memory take
 * about 10 MB, so only once generations are likely.
 */
export function startGpu() {
    const ret = wasm.startGpu();
    if (ret[1]) {
        throw takeFromExternrefTable0(ret[0]);
    }
}

/**
 * @param {any} job
 * @returns {Promise<any>}
 */
export function synthesize(job) {
    const ret = wasm.synthesize(job);
    return ret;
}

export function terminateWorkers() {
    wasm.terminateWorkers();
}

/**
 * Run the task loop of a worker (called by js/worker.js).
 * @param {Array<any>} queued
 * @param {string} core_url
 */
export function workerStart(queued, core_url) {
    const ptr0 = passStringToWasm0(core_url, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    wasm.workerStart(queued, ptr0, len0);
}
function __wbg_get_imports() {
    const import0 = {
        __proto__: null,
        __wbg_Error_562e9416b3d784fb: function(arg0, arg1) {
            var v0 = getCachedStringFromWasm0(arg0, arg1);
            const ret = Error(v0);
            return ret;
        },
        __wbg___spatialPlaying_8cf7b02fce444293: function(arg0) {
            const ret = arg0.__spatialPlaying;
            return isLikeNone(ret) ? 0xFFFFFF : ret ? 1 : 0;
        },
        __wbg___wbindgen_boolean_get_7ad5fa40acd34b97: function(arg0) {
            const v = arg0;
            const ret = typeof(v) === 'boolean' ? v : undefined;
            return isLikeNone(ret) ? 0xFFFFFF : ret ? 1 : 0;
        },
        __wbg___wbindgen_debug_string_dc1dadd35b3e7e2d: function(arg0, arg1) {
            const ret = debugString(arg1);
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg___wbindgen_is_falsy_f8663756777943e1: function(arg0) {
            const ret = !arg0;
            return ret;
        },
        __wbg___wbindgen_is_function_4c000aa02c8b9599: function(arg0) {
            const ret = typeof(arg0) === 'function';
            return ret;
        },
        __wbg___wbindgen_is_null_8442f39dfd49072b: function(arg0) {
            const ret = arg0 === null;
            return ret;
        },
        __wbg___wbindgen_is_object_4d0b3e7add4a4675: function(arg0) {
            const val = arg0;
            const ret = typeof(val) === 'object' && val !== null;
            return ret;
        },
        __wbg___wbindgen_is_string_025f5a7e962c86ed: function(arg0) {
            const ret = typeof(arg0) === 'string';
            return ret;
        },
        __wbg___wbindgen_is_undefined_d7900680c4b516fa: function(arg0) {
            const ret = arg0 === undefined;
            return ret;
        },
        __wbg___wbindgen_jsval_eq_a6eb8430514a3851: function(arg0, arg1) {
            const ret = arg0 === arg1;
            return ret;
        },
        __wbg___wbindgen_number_get_b43464d9a51bf96f: function(arg0, arg1) {
            const obj = arg1;
            const ret = typeof(obj) === 'number' ? obj : undefined;
            getDataViewMemory0().setFloat64((arg0 >>> 0) + 8 * 1, isLikeNone(ret) ? 0 : ret, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, !isLikeNone(ret), true);
        },
        __wbg___wbindgen_string_get_79aced79d7fa0b56: function(arg0, arg1) {
            const obj = arg1;
            const ret = typeof(obj) === 'string' ? obj : undefined;
            var ptr1 = isLikeNone(ret) ? 0 : passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            var len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg___wbindgen_throw_a69a1cfc42edeaa0: function(arg0, arg1) {
            var v0 = getCachedStringFromWasm0(arg0, arg1);
            throw new Error(v0);
        },
        __wbg__wbg_cb_unref_9baf4a35d4541521: function(arg0) {
            arg0._wbg_cb_unref();
        },
        __wbg_abi_version_50ac6caf09fc61c6: function() { return handleError(function (arg0) {
            const ret = arg0.abi_version();
            return ret;
        }, arguments); },
        __wbg_activeElement_0ddd708fa0093b25: function(arg0) {
            const ret = arg0.activeElement;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_active_cb41fda8093102b9: function(arg0) {
            const ret = arg0.active;
            return ret;
        },
        __wbg_addColorStop_868761432c5ee8bc: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            var v0 = getCachedStringFromWasm0(arg2, arg3);
            arg0.addColorStop(arg1, v0);
        }, arguments); },
        __wbg_addEventListener_55bd790c5375d8d3: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.addEventListener(v0, arg3, arg4);
        }, arguments); },
        __wbg_addEventListener_a409fe8fd88372b4: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.addEventListener(v0, arg3);
        }, arguments); },
        __wbg_addPath_2293315446db1adf: function(arg0, arg1) {
            arg0.addPath(arg1);
        },
        __wbg_add_103bf86343952ca0: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = Atomics.add(arg0, arg1 >>> 0, arg2);
            return ret;
        }, arguments); },
        __wbg_add_34c0928ea16c2f0c: function(arg0, arg1) {
            const ret = arg0.add(arg1);
            return ret;
        },
        __wbg_add_ee605e0ff56f250d: function() { return handleError(function (arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.add(v0);
        }, arguments); },
        __wbg_align_pairs_832e4455ecbcf6d3: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8) {
            arg0.align_pairs(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0, arg4 >>> 0, arg5 >>> 0, arg6 >>> 0, arg7 >>> 0, arg8 >>> 0);
        }, arguments); },
        __wbg_all_8d48e329c9d0b1c9: function(arg0) {
            const ret = Promise.all(arg0);
            return ret;
        },
        __wbg_alloc_bytes_7209c9ddc7d49d7f: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.alloc_bytes(arg1 >>> 0);
            return ret;
        }, arguments); },
        __wbg_analyserConnected_18282fe4a962fc3e: function(arg0) {
            const ret = arg0.analyserConnected;
            return ret;
        },
        __wbg_analyserL_bf300cf0af292647: function(arg0) {
            const ret = arg0.analyserL;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_analyserR_068d7e11a4020750: function(arg0) {
            const ret = arg0.analyserR;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_analyser_07d0c28b3f1e5323: function(arg0) {
            const ret = arg0.analyser;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_appendChild_ad0b6be786fa3d3c: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.appendChild(arg1);
            return ret;
        }, arguments); },
        __wbg_apply_f09069e68215f397: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = arg0.apply(arg1, arg2);
            return ret;
        }, arguments); },
        __wbg_arc_1fafa78c02338b1e: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5) {
            arg0.arc(arg1, arg2, arg3, arg4, arg5);
        }, arguments); },
        __wbg_arrayBuffer_426679e2462fec27: function() { return handleError(function (arg0) {
            const ret = arg0.arrayBuffer();
            return ret;
        }, arguments); },
        __wbg_assign_e45d628c93f5965b: function(arg0, arg1) {
            const ret = Object.assign(arg0, arg1);
            return ret;
        },
        __wbg_autoSuspended_0857311789b3400f: function(arg0) {
            const ret = arg0.autoSuspended;
            return ret;
        },
        __wbg_baseLatency_6b9b2986c2d957dc: function(arg0, arg1) {
            const ret = arg1.baseLatency;
            getDataViewMemory0().setFloat64((arg0 >>> 0) + 8 * 1, isLikeNone(ret) ? 0 : ret, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, !isLikeNone(ret), true);
        },
        __wbg_baseURI_b9e0b68ab014ccae: function() { return handleError(function (arg0, arg1) {
            const ret = arg1.baseURI;
            var ptr1 = isLikeNone(ret) ? 0 : passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            var len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        }, arguments); },
        __wbg_beginComputePass_baf94dfce402150d: function(arg0) {
            const ret = arg0.beginComputePass();
            return ret;
        },
        __wbg_beginPath_c4b93e1a3bed0d97: function(arg0) {
            arg0.beginPath();
        },
        __wbg_body_954881276f2731ba: function(arg0) {
            const ret = arg0.body;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_bottom_1e0117cc919507f6: function(arg0) {
            const ret = arg0.bottom;
            return ret;
        },
        __wbg_bs1770_coeffs_5b50d7707114b827: function() { return handleError(function (arg0, arg1, arg2) {
            arg0.bs1770_coeffs(arg1, arg2 >>> 0);
        }, arguments); },
        __wbg_buffer_288ced8caba842c7: function(arg0) {
            const ret = arg0.buffer;
            return ret;
        },
        __wbg_buffer_653491383b766312: function(arg0) {
            const ret = arg0.buffer;
            return ret;
        },
        __wbg_buffer_9f1abb245400cc4c: function(arg0) {
            const ret = arg0.buffer;
            return ret;
        },
        __wbg_buffer_d55e40e2e541ec43: function(arg0) {
            const ret = arg0.buffer;
            return ret;
        },
        __wbg_buffer_e9104b82cafa663c: function(arg0) {
            const ret = arg0.buffer;
            return ret;
        },
        __wbg_build_parametric_eq_67a6d935dbfecc66: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5, arg6) {
            const ret = arg0.build_parametric_eq(arg1 >>> 0, arg2 >>> 0, arg3, arg4, arg5 >>> 0, arg6 >>> 0);
            return ret;
        }, arguments); },
        __wbg_butterworth_sos_2a988bf49a51b4e0: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5) {
            const ret = arg0.butterworth_sos(arg1, arg2, arg3, arg4, arg5 >>> 0);
            return ret;
        }, arguments); },
        __wbg_byobRequest_1da20102faae7f6f: function(arg0) {
            const ret = arg0.byobRequest;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_byteLength_9755b90d1a2f859c: function(arg0) {
            const ret = arg0.byteLength;
            return ret;
        },
        __wbg_byteLength_a0237dd87f72e154: function(arg0) {
            const ret = arg0.byteLength;
            return ret;
        },
        __wbg_byteOffset_4aa4ddf9ae9ce3b7: function(arg0) {
            const ret = arg0.byteOffset;
            return ret;
        },
        __wbg_byteOffset_7c0f8fa53468681c: function(arg0) {
            const ret = arg0.byteOffset;
            return ret;
        },
        __wbg_call_1ed2cbd31c4fe009: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            const ret = arg0.call(arg1, arg2, arg3);
            return ret;
        }, arguments); },
        __wbg_call_727f7286833437fb: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5, arg6) {
            const ret = arg0.call(arg1, arg2, arg3, arg4, arg5, arg6);
            return ret;
        }, arguments); },
        __wbg_call_a3262fb19e5defc3: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = arg0.call(arg1, arg2);
            return ret;
        }, arguments); },
        __wbg_call_b2e2ed489b729391: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.call(arg1);
            return ret;
        }, arguments); },
        __wbg_call_d618bf8d79b824e9: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            const ret = arg0.call(arg1, arg2, arg3, arg4);
            return ret;
        }, arguments); },
        __wbg_call_f3e4736ebc78d43b: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5, arg6, arg7) {
            const ret = arg0.call(arg1, arg2, arg3, arg4, arg5, arg6, arg7);
            return ret;
        }, arguments); },
        __wbg_call_fa6adad4f9b37ea5: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5) {
            const ret = arg0.call(arg1, arg2, arg3, arg4, arg5);
            return ret;
        }, arguments); },
        __wbg_cancelBubble_c77a8d75de01c164: function(arg0) {
            const ret = arg0.cancelBubble;
            return ret;
        },
        __wbg_checked_7cb0c6d85264a64d: function(arg0) {
            const ret = arg0.checked;
            return ret;
        },
        __wbg_childNodes_b12eae707679ed84: function(arg0) {
            const ret = arg0.childNodes;
            return ret;
        },
        __wbg_classList_4e31674024a30406: function(arg0) {
            const ret = arg0.classList;
            return ret;
        },
        __wbg_clearInterval_2ed00e80b9bdc143: function(arg0) {
            const ret = clearInterval(arg0);
            return ret;
        },
        __wbg_clearInterval_4c42c8e9e99275d1: function(arg0, arg1) {
            arg0.clearInterval(arg1);
        },
        __wbg_clearRect_f3a5000a617b4dff: function(arg0, arg1, arg2, arg3, arg4) {
            arg0.clearRect(arg1, arg2, arg3, arg4);
        },
        __wbg_clearTimeout_0f2aca2ebb5cc172: function(arg0, arg1) {
            arg0.clearTimeout(arg1);
        },
        __wbg_clearTimeout_122249a6036df0eb: function(arg0) {
            const ret = clearTimeout(arg0);
            return ret;
        },
        __wbg_click_e752e8ab8f11b843: function(arg0) {
            arg0.click();
        },
        __wbg_clientHeight_c63071c58c9ad0ca: function(arg0) {
            const ret = arg0.clientHeight;
            return ret;
        },
        __wbg_clientLeft_df0a5110de912c03: function(arg0) {
            const ret = arg0.clientLeft;
            return ret;
        },
        __wbg_clientTop_b1c7246cf21c07a6: function(arg0) {
            const ret = arg0.clientTop;
            return ret;
        },
        __wbg_clientWidth_0b6562f8045cb810: function(arg0) {
            const ret = arg0.clientWidth;
            return ret;
        },
        __wbg_clip_ae6c74aaf58b9241: function(arg0) {
            arg0.clip();
        },
        __wbg_clipped_baa3f0637f342720: function(arg0) {
            const ret = arg0.clipped;
            return ret;
        },
        __wbg_cloneNode_62bf72bc336af4c1: function() { return handleError(function (arg0) {
            const ret = arg0.cloneNode();
            return ret;
        }, arguments); },
        __wbg_cloneNode_9921336c6c3e94ae: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.cloneNode(arg1 !== 0);
            return ret;
        }, arguments); },
        __wbg_closePath_54972df03afc8637: function(arg0) {
            arg0.closePath();
        },
        __wbg_closePath_68ea687373591985: function(arg0) {
            arg0.closePath();
        },
        __wbg_close_843cc78a39f9c962: function(arg0) {
            arg0.close();
        },
        __wbg_close_c180b82b3762f654: function(arg0) {
            arg0.close();
        },
        __wbg_close_e27dfdde9268715a: function() { return handleError(function (arg0) {
            arg0.close();
        }, arguments); },
        __wbg_close_f66aaec15f64e178: function() { return handleError(function (arg0) {
            arg0.close();
        }, arguments); },
        __wbg_closest_99f74b376cf8bcbf: function() { return handleError(function (arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.closest(v0);
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        }, arguments); },
        __wbg_composedPath_68d5fdfbda92eec0: function(arg0) {
            const ret = arg0.composedPath();
            return ret;
        },
        __wbg_confirm_f30d4ffa6ab08c3a: function() { return handleError(function (arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.confirm(v0);
            return ret;
        }, arguments); },
        __wbg_construct_0360cc6db1c3a75d: function() { return handleError(function (arg0, arg1) {
            const ret = Reflect.construct(arg0, arg1);
            return ret;
        }, arguments); },
        __wbg_contains_0ab7d39e53606aed: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.contains(v0);
            return ret;
        },
        __wbg_contains_ec1ab873d73addb2: function(arg0, arg1) {
            const ret = arg0.contains(arg1);
            return ret;
        },
        __wbg_content_72fb0eca9f284a36: function(arg0) {
            const ret = arg0.content;
            return ret;
        },
        __wbg_contextTime_2180318c543c22dd: function(arg0, arg1) {
            const ret = arg1.contextTime;
            getDataViewMemory0().setFloat64((arg0 >>> 0) + 8 * 1, isLikeNone(ret) ? 0 : ret, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, !isLikeNone(ret), true);
        },
        __wbg_context_8763689d2b755211: function(arg0) {
            const ret = arg0.context;
            return ret;
        },
        __wbg_copyBufferToBuffer_8184140f5b520164: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5) {
            arg0.copyBufferToBuffer(arg1, arg2 >>> 0, arg3, arg4 >>> 0, arg5 >>> 0);
        }, arguments); },
        __wbg_cos_1479ef95fdfc721c: function(arg0) {
            const ret = Math.cos(arg0);
            return ret;
        },
        __wbg_createBindGroup_933530dcc5022002: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.createBindGroup(arg1);
            return ret;
        }, arguments); },
        __wbg_createBuffer_dad903f153c69b25: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.createBuffer(arg1);
            return ret;
        }, arguments); },
        __wbg_createCommandEncoder_462645723a156703: function(arg0) {
            const ret = arg0.createCommandEncoder();
            return ret;
        },
        __wbg_createComment_5a3a066269c9b7bb: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.createComment(v0);
            return ret;
        },
        __wbg_createComputePipelineAsync_e51bd0c1fc88fd4f: function(arg0, arg1) {
            const ret = arg0.createComputePipelineAsync(arg1);
            return ret;
        },
        __wbg_createElement_8706dc39bcfdd837: function() { return handleError(function (arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.createElement(v0);
            return ret;
        }, arguments); },
        __wbg_createIndex_3afe0104809ca4aa: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.createIndex(v0, arg3, arg4);
            return ret;
        }, arguments); },
        __wbg_createLinearGradient_d7dc3dc67671dc5a: function(arg0, arg1, arg2, arg3, arg4) {
            const ret = arg0.createLinearGradient(arg1, arg2, arg3, arg4);
            return ret;
        },
        __wbg_createObjectStore_f1f81f110427f53b: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.createObjectStore(v0, arg3);
            return ret;
        }, arguments); },
        __wbg_createObjectURL_d058e9fa20ce40f4: function() { return handleError(function (arg0, arg1) {
            const ret = URL.createObjectURL(arg1);
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        }, arguments); },
        __wbg_createRadialGradient_0e49a11447325334: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5, arg6) {
            const ret = arg0.createRadialGradient(arg1, arg2, arg3, arg4, arg5, arg6);
            return ret;
        }, arguments); },
        __wbg_createShaderModule_c572a8442d4ab789: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.createShaderModule(arg1);
            return ret;
        }, arguments); },
        __wbg_createTextNode_7d47c3abc772f5c9: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.createTextNode(v0);
            return ret;
        },
        __wbg_ctf_db_sum_dirs_93b5f8565522dc00: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            arg0.ctf_db_sum_dirs(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0);
        }, arguments); },
        __wbg_ctx_a172cce54c115ee2: function(arg0) {
            const ret = arg0.ctx;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_currentTime_dc50397776c8b862: function(arg0) {
            const ret = arg0.currentTime;
            return ret;
        },
        __wbg_data_75a951473578faa1: function(arg0) {
            const ret = arg0.data;
            return ret;
        },
        __wbg_deleteIndex_b6f781827fefa84e: function() { return handleError(function (arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.deleteIndex(v0);
        }, arguments); },
        __wbg_deleteObjectStore_7b576f44c8a3c651: function() { return handleError(function (arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.deleteObjectStore(v0);
        }, arguments); },
        __wbg_deleteProperty_8638901ff2134d57: function() { return handleError(function (arg0, arg1) {
            const ret = Reflect.deleteProperty(arg0, arg1);
            return ret;
        }, arguments); },
        __wbg_delete_45aba8bce8224b74: function(arg0, arg1) {
            const ret = arg0.delete(arg1);
            return ret;
        },
        __wbg_delete_48078612b174f647: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.delete(arg1);
            return ret;
        }, arguments); },
        __wbg_destroy_8a95ff6d98568bd8: function(arg0) {
            arg0.destroy();
        },
        __wbg_devicePixelRatio_96d662ff77b2c4ba: function(arg0) {
            const ret = arg0.devicePixelRatio;
            return ret;
        },
        __wbg_df_sum_46272c14ba24b599: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9, arg10, arg11) {
            arg0.df_sum(arg1 >>> 0, arg2 >>> 0, arg3, arg4 >>> 0, arg5 >>> 0, arg6 >>> 0, arg7 >>> 0, arg8 >>> 0, arg9 >>> 0, arg10, arg11 >>> 0);
        }, arguments); },
        __wbg_disconnect_d0b9499cbae9a3b2: function(arg0) {
            arg0.disconnect();
        },
        __wbg_dispatchEvent_fb7e850f2d6badc3: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.dispatchEvent(arg1);
            return ret;
        }, arguments); },
        __wbg_dispatchWorkgroups_8678099bb025b55f: function(arg0, arg1, arg2) {
            arg0.dispatchWorkgroups(arg1 >>> 0, arg2 >>> 0);
        },
        __wbg_documentElement_f974a4fe1787d9eb: function(arg0) {
            const ret = arg0.documentElement;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_document_57ebcbd4f26217d1: function(arg0) {
            const ret = arg0.document;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_encodeURIComponent_637c8c32a27a85c2: function(arg0, arg1) {
            var v0 = getCachedStringFromWasm0(arg0, arg1);
            const ret = encodeURIComponent(v0);
            return ret;
        },
        __wbg_encodeURI_02cb77e0e515d810: function(arg0, arg1) {
            var v0 = getCachedStringFromWasm0(arg0, arg1);
            const ret = encodeURI(v0);
            return ret;
        },
        __wbg_end_7ef77c6db5491867: function(arg0) {
            arg0.end();
        },
        __wbg_ended_7f2c339f0847439e: function(arg0) {
            const ret = arg0.ended;
            return ret;
        },
        __wbg_engine_cell_matrix_038018865faff369: function() { return handleError(function (arg0, arg1) {
            arg0.engine_cell_matrix(arg1 >>> 0);
        }, arguments); },
        __wbg_engine_cells_alloc_53433287cbdc9062: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            const ret = arg0.engine_cells_alloc(arg1 >>> 0, arg2 >>> 0, arg3);
            return ret;
        }, arguments); },
        __wbg_engine_cells_ready_86a25b57b39cc15f: function() { return handleError(function (arg0) {
            arg0.engine_cells_ready();
        }, arguments); },
        __wbg_engine_export_pair_46e1400d958f8747: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9) {
            arg0.engine_export_pair(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0, arg4, arg5 >>> 0, arg6 >>> 0, arg7 >>> 0, arg8 >>> 0, arg9 >>> 0);
        }, arguments); },
        __wbg_engine_filter_cells_12c9fabc219f2a4f: function() { return handleError(function (arg0, arg1) {
            arg0.engine_filter_cells(arg1 >>> 0);
        }, arguments); },
        __wbg_engine_finish_base_9ff7e792b7d0574e: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = arg0.engine_finish_base(arg1, arg2);
            return ret;
        }, arguments); },
        __wbg_engine_grid_ptr_b70dff8246e2b6bf: function() { return handleError(function (arg0) {
            const ret = arg0.engine_grid_ptr();
            return ret;
        }, arguments); },
        __wbg_engine_len_6258f8c71b1db178: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.engine_len(arg1);
            return ret;
        }, arguments); },
        __wbg_engine_modes_602ae5c3a92fb064: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.engine_modes(arg1 >>> 0);
            return ret;
        }, arguments); },
        __wbg_engine_out_ptr_55c1ecccf541abf8: function() { return handleError(function (arg0) {
            const ret = arg0.engine_out_ptr();
            return ret;
        }, arguments); },
        __wbg_engine_peak_a393a3a72f85d17d: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5, arg6) {
            const ret = arg0.engine_peak(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0, arg4 >>> 0, arg5 >>> 0, arg6);
            return ret;
        }, arguments); },
        __wbg_engine_prepare_87a3bb2607e0a264: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9, arg10, arg11, arg12, arg13, arg14) {
            arg0.engine_prepare(arg1, arg2, arg3 >>> 0, arg4 >>> 0, arg5 >>> 0, arg6 >>> 0, arg7 >>> 0, arg8 >>> 0, arg9, arg10, arg11, arg12 >>> 0, arg13 >>> 0, arg14);
        }, arguments); },
        __wbg_engine_ptr_d29ca8186ff9a94b: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.engine_ptr(arg1);
            return ret;
        }, arguments); },
        __wbg_engine_release_inputs_118498ab2cfc7175: function() { return handleError(function (arg0) {
            arg0.engine_release_inputs();
        }, arguments); },
        __wbg_engine_render_2d4612f677d3ebe4: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5, arg6) {
            const ret = arg0.engine_render(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0, arg4 >>> 0, arg5 >>> 0, arg6 >>> 0);
            return ret;
        }, arguments); },
        __wbg_engine_render_input_cd077d93736f0e58: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            const ret = arg0.engine_render_input(arg1, arg2, arg3, arg4 >>> 0);
            return ret;
        }, arguments); },
        __wbg_engine_replay_floor_b09ad657815a25d4: function() { return handleError(function (arg0) {
            const ret = arg0.engine_replay_floor();
            return ret;
        }, arguments); },
        __wbg_engine_room_alloc_2a33e1eab60f2ae4: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            const ret = arg0.engine_room_alloc(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0);
            return ret;
        }, arguments); },
        __wbg_engine_room_gain_42a5233d6868fde0: function() { return handleError(function (arg0, arg1) {
            arg0.engine_room_gain(arg1);
        }, arguments); },
        __wbg_engine_room_ptr_df5073c6d5ff96a2: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            const ret = arg0.engine_room_ptr(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0, arg4);
            return ret;
        }, arguments); },
        __wbg_engine_sample_ptr_be108ed8ecab747e: function() { return handleError(function (arg0) {
            const ret = arg0.engine_sample_ptr();
            return ret;
        }, arguments); },
        __wbg_engine_scale_c811a0e380d155fa: function() { return handleError(function (arg0) {
            const ret = arg0.engine_scale();
            return ret;
        }, arguments); },
        __wbg_engine_stats_ptr_55ed88dbaf1bbcd9: function() { return handleError(function (arg0) {
            const ret = arg0.engine_stats_ptr();
            return ret;
        }, arguments); },
        __wbg_engine_sub_revision_80aba68436a2f9d7: function() { return handleError(function (arg0) {
            const ret = arg0.engine_sub_revision();
            return ret;
        }, arguments); },
        __wbg_enqueue_e125527c8b98aa1f: function() { return handleError(function (arg0, arg1) {
            arg0.enqueue(arg1);
        }, arguments); },
        __wbg_eq_basis_29cacc79e099d8fb: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            arg0.eq_basis(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0, arg4 >>> 0);
        }, arguments); },
        __wbg_eq_combine_6bb82ff07904ffae: function() { return handleError(function (arg0) {
            const ret = arg0.eq_combine();
            return ret;
        }, arguments); },
        __wbg_eq_design_9f75d250ce32a5f0: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5, arg6, arg7) {
            const ret = arg0.eq_design(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0, arg4 >>> 0, arg5 >>> 0, arg6 >>> 0, arg7 >>> 0);
            return ret;
        }, arguments); },
        __wbg_eq_factor_2ec76ac92585c833: function() { return handleError(function (arg0, arg1) {
            arg0.eq_factor(arg1);
        }, arguments); },
        __wbg_eq_len_3cdd4981c88ca9d4: function() { return handleError(function (arg0) {
            const ret = arg0.eq_len();
            return ret;
        }, arguments); },
        __wbg_eq_part_dbe9c0411ec07fd9: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            arg0.eq_part(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0);
        }, arguments); },
        __wbg_eq_ptr_37718cfb907e0096: function() { return handleError(function (arg0) {
            const ret = arg0.eq_ptr();
            return ret;
        }, arguments); },
        __wbg_error_0e2122762e774469: function(arg0, arg1) {
            var v0 = getCachedStringFromWasm0(arg0, arg1);
            console.error(v0);
        },
        __wbg_error_98be13086f562488: function() { return handleError(function (arg0) {
            const ret = arg0.error;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        }, arguments); },
        __wbg_error_a8bb5157f2bf00ad: function(arg0) {
            const ret = arg0.error;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_exports_8399c14003152e7a: function(arg0) {
            const ret = arg0.exports;
            return ret;
        },
        __wbg_fMax_20a6c5351155fd57: function(arg0) {
            const ret = arg0.fMax;
            return ret;
        },
        __wbg_fMin_95c7e2ebf0d3eb33: function(arg0) {
            const ret = arg0.fMin;
            return ret;
        },
        __wbg_fade_delay_inplace_3ee4bdde3d2d686e: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5) {
            const ret = arg0.fade_delay_inplace(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0, arg4 >>> 0, arg5);
            return ret;
        }, arguments); },
        __wbg_fetch_208fc9c482e82d09: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.fetch(v0);
            return ret;
        },
        __wbg_fftAnalyser_b1da6c18910ba5e0: function(arg0) {
            const ret = arg0.fftAnalyser;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_fftSize_52e0ac2a0bbead9b: function(arg0) {
            const ret = arg0.fftSize;
            return ret;
        },
        __wbg_fftTapConnected_fdb6a5bce558f050: function(arg0) {
            const ret = arg0.fftTapConnected;
            return ret;
        },
        __wbg_fillRect_0397a8f676982295: function(arg0, arg1, arg2, arg3, arg4) {
            arg0.fillRect(arg1, arg2, arg3, arg4);
        },
        __wbg_fillText_a4dfefebd8bd75ec: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.fillText(v0, arg3, arg4);
        }, arguments); },
        __wbg_fill_11f41e4b41b05afa: function(arg0, arg1, arg2, arg3) {
            const ret = arg0.fill(arg1, arg2 >>> 0, arg3 >>> 0);
            return ret;
        },
        __wbg_fill_26f0c0288bd6b2dc: function(arg0, arg1, arg2, arg3) {
            const ret = arg0.fill(arg1, arg2 >>> 0, arg3 >>> 0);
            return ret;
        },
        __wbg_fill_888716574d0fe922: function(arg0, arg1, arg2, arg3) {
            const ret = arg0.fill(arg1, arg2 >>> 0, arg3 >>> 0);
            return ret;
        },
        __wbg_fill_a0b334ad4c374991: function(arg0) {
            arg0.fill();
        },
        __wbg_fill_d132004ab6df4bee: function(arg0, arg1) {
            arg0.fill(arg1);
        },
        __wbg_filter_pairs_3bae3f11a5e6d2cc: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5, arg6, arg7) {
            arg0.filter_pairs(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0, arg4 >>> 0, arg5, arg6 >>> 0, arg7 >>> 0);
        }, arguments); },
        __wbg_finish_8f8cbaa6592c82d8: function(arg0) {
            const ret = arg0.finish();
            return ret;
        },
        __wbg_firstChild_688cfa178fb4cc5b: function(arg0) {
            const ret = arg0.firstChild;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_firstElementChild_df5fa7754503b49c: function(arg0) {
            const ret = arg0.firstElementChild;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_focus_47bc399552d77bfa: function() { return handleError(function (arg0) {
            arg0.focus();
        }, arguments); },
        __wbg_free_bytes_f114d0a151eead25: function() { return handleError(function (arg0, arg1, arg2) {
            arg0.free_bytes(arg1 >>> 0, arg2 >>> 0);
        }, arguments); },
        __wbg_frequencyBinCount_e02f972bff871f54: function(arg0) {
            const ret = arg0.frequencyBinCount;
            return ret;
        },
        __wbg_from_771a5ef3412aa473: function(arg0) {
            const ret = Array.from(arg0);
            return ret;
        },
        __wbg_getAllKeys_0070887a37c074af: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = arg0.getAllKeys(arg1, arg2 >>> 0);
            return ret;
        }, arguments); },
        __wbg_getAllKeys_1d8403cab5471e22: function() { return handleError(function (arg0) {
            const ret = arg0.getAllKeys();
            return ret;
        }, arguments); },
        __wbg_getAllKeys_4f65b272779711ae: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.getAllKeys(arg1);
            return ret;
        }, arguments); },
        __wbg_getAttribute_66d8b86d3b6ebf88: function(arg0, arg1, arg2, arg3) {
            var v0 = getCachedStringFromWasm0(arg2, arg3);
            const ret = arg1.getAttribute(v0);
            var ptr2 = isLikeNone(ret) ? 0 : passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            var len2 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len2, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr2, true);
        },
        __wbg_getBoundingClientRect_ae727aef4c0bb590: function(arg0) {
            const ret = arg0.getBoundingClientRect();
            return ret;
        },
        __wbg_getComputedStyle_dee70e4bd4e7b460: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.getComputedStyle(arg1);
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        }, arguments); },
        __wbg_getContext_4ffd840f262be757: function() { return handleError(function (arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.getContext(v0);
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        }, arguments); },
        __wbg_getDate_4199a4559e1358b3: function(arg0) {
            const ret = arg0.getDate();
            return ret;
        },
        __wbg_getElementById_cc0e282340877abe: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.getElementById(v0);
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_getFloatFrequencyData_da0c977b7b6fc54b: function(arg0, arg1, arg2) {
            arg0.getFloatFrequencyData(getArrayF32FromWasm0(arg1, arg2));
        },
        __wbg_getFloatTimeDomainData_34a9145aabf24882: function(arg0, arg1, arg2) {
            arg0.getFloatTimeDomainData(getArrayF32FromWasm0(arg1, arg2));
        },
        __wbg_getFullYear_7b3fadd8fe8b9947: function(arg0) {
            const ret = arg0.getFullYear();
            return ret;
        },
        __wbg_getHours_3486e5dee0f50243: function(arg0) {
            const ret = arg0.getHours();
            return ret;
        },
        __wbg_getItem_e17cd87d88a8aa83: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            var v0 = getCachedStringFromWasm0(arg2, arg3);
            const ret = arg1.getItem(v0);
            var ptr2 = isLikeNone(ret) ? 0 : passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            var len2 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len2, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr2, true);
        }, arguments); },
        __wbg_getMappedRange_4119cb4880ef309c: function() { return handleError(function (arg0) {
            const ret = arg0.getMappedRange();
            return ret;
        }, arguments); },
        __wbg_getMinutes_eae4923b224799ff: function(arg0) {
            const ret = arg0.getMinutes();
            return ret;
        },
        __wbg_getMonth_55f5848fe40d30cf: function(arg0) {
            const ret = arg0.getMonth();
            return ret;
        },
        __wbg_getOutputTimestamp_24fb944f1cdfb355: function(arg0) {
            const ret = arg0.getOutputTimestamp();
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_getPropertyValue_0ae5a48121a1aea9: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            var v0 = getCachedStringFromWasm0(arg2, arg3);
            const ret = arg1.getPropertyValue(v0);
            const ptr2 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len2 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len2, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr2, true);
        }, arguments); },
        __wbg_getPrototypeOf_39dffae5c0881b46: function() { return handleError(function (arg0) {
            const ret = Reflect.getPrototypeOf(arg0);
            return ret;
        }, arguments); },
        __wbg_getSeconds_cb56fb707320f1f9: function(arg0) {
            const ret = arg0.getSeconds();
            return ret;
        },
        __wbg_get_0230fb53386ecfd4: function(arg0, arg1) {
            const ret = arg0.get(arg1);
            return ret;
        },
        __wbg_get_08a381e55c8b973b: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.get(arg1);
            return ret;
        }, arguments); },
        __wbg_get_26c2f0d9d84caf00: function(arg0, arg1, arg2, arg3) {
            var v0 = getCachedStringFromWasm0(arg2, arg3);
            const ret = arg1.get(v0);
            var ptr2 = isLikeNone(ret) ? 0 : passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            var len2 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len2, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr2, true);
        },
        __wbg_get_693a1c42b3753886: function(arg0, arg1, arg2) {
            const ret = arg1[arg2 >>> 0];
            var ptr1 = isLikeNone(ret) ? 0 : passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            var len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_get_7fc740d84c515190: function(arg0, arg1) {
            const ret = arg0[arg1 >>> 0];
            return ret;
        },
        __wbg_get_8f2171f01c9b2a3d: function() { return handleError(function (arg0, arg1) {
            const ret = Reflect.get(arg0, arg1 >>> 0);
            return ret;
        }, arguments); },
        __wbg_get_f60da4b03334108f: function() { return handleError(function (arg0, arg1) {
            const ret = Reflect.get(arg0, arg1);
            return ret;
        }, arguments); },
        __wbg_get_index_0b2bbce5db6fe1b9: function(arg0, arg1) {
            const ret = arg0[arg1 >>> 0];
            return ret;
        },
        __wbg_get_index_1d73e02025e344b0: function(arg0, arg1) {
            const ret = arg0[arg1 >>> 0];
            return ret;
        },
        __wbg_get_index_771678c94b1551f1: function(arg0, arg1) {
            const ret = arg0[arg1 >>> 0];
            return ret;
        },
        __wbg_get_unchecked_d336d9096ad9175f: function(arg0, arg1) {
            const ret = arg0[arg1 >>> 0];
            return ret;
        },
        __wbg_grid_eq_dbf6135b3ebfb34f: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            arg0.grid_eq(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0, arg4 >>> 0);
        }, arguments); },
        __wbg_grow_d55df877efeac606: function(arg0, arg1) {
            const ret = arg0.grow(arg1 >>> 0);
            return ret;
        },
        __wbg_hasAttribute_3d764ffaa0893482: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.hasAttribute(v0);
            return ret;
        },
        __wbg_hasFocus_1760ef476ed44a44: function() { return handleError(function (arg0) {
            const ret = arg0.hasFocus();
            return ret;
        }, arguments); },
        __wbg_has_0f827fc28b3a7efc: function() { return handleError(function (arg0, arg1) {
            const ret = Reflect.has(arg0, arg1);
            return ret;
        }, arguments); },
        __wbg_has_a0d8796fa214cc69: function(arg0, arg1) {
            const ret = arg0.has(arg1);
            return ret;
        },
        __wbg_hash_f4361326eb0c66bf: function() { return handleError(function (arg0, arg1) {
            const ret = arg1.hash;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        }, arguments); },
        __wbg_height_49b391cff3dc4a7f: function(arg0) {
            const ret = arg0.height;
            return ret;
        },
        __wbg_height_66c4024b56e617bc: function(arg0) {
            const ret = arg0.height;
            return ret;
        },
        __wbg_hidden_35627356eb501d82: function(arg0) {
            const ret = arg0.hidden;
            return ret;
        },
        __wbg_host_ce3fa656392d484d: function(arg0) {
            const ret = arg0.host;
            return ret;
        },
        __wbg_href_846ab0d3a06bb222: function(arg0, arg1) {
            const ret = arg1.href;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_inRecoveryLadder_bba65c3aa4d26346: function(arg0) {
            const ret = arg0.inRecoveryLadder;
            return ret;
        },
        __wbg_includes_ff30558a33ab492e: function(arg0, arg1, arg2) {
            const ret = arg0.includes(arg1, arg2);
            return ret;
        },
        __wbg_indexNames_9347d0f122ac23e4: function(arg0) {
            const ret = arg0.indexNames;
            return ret;
        },
        __wbg_index_5618c0fc59d65836: function() { return handleError(function (arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.index(v0);
            return ret;
        }, arguments); },
        __wbg_init_772489768b40c8ed: function() { return handleError(function (arg0) {
            arg0.init();
        }, arguments); },
        __wbg_innerHeight_4e079eafa5103cc1: function() { return handleError(function (arg0) {
            const ret = arg0.innerHeight;
            return ret;
        }, arguments); },
        __wbg_innerWidth_ce44f05da04fbff8: function() { return handleError(function (arg0) {
            const ret = arg0.innerWidth;
            return ret;
        }, arguments); },
        __wbg_insertBefore_38c19142703dd69c: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = arg0.insertBefore(arg1, arg2);
            return ret;
        }, arguments); },
        __wbg_instanceof_ArrayBuffer_b34c238bb3272da7: function(arg0) {
            let result;
            try {
                result = arg0 instanceof ArrayBuffer;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_Blob_3568ec43cd919953: function(arg0) {
            let result;
            try {
                result = arg0 instanceof Blob;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_CanvasRenderingContext2d_c87459d3b2df16b2: function(arg0) {
            let result;
            try {
                result = arg0 instanceof CanvasRenderingContext2D;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_Element_a774e428da2f8974: function(arg0) {
            let result;
            try {
                result = arg0 instanceof Element;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_ErrorEvent_12503218b85927ff: function(arg0) {
            let result;
            try {
                result = arg0 instanceof ErrorEvent;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_Float32Array_aa2c6212f095a32b: function(arg0) {
            let result;
            try {
                result = arg0 instanceof Float32Array;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_Float64Array_95b0d7ad1103ff3c: function(arg0) {
            let result;
            try {
                result = arg0 instanceof Float64Array;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_HtmlCanvasElement_fd1ff43a22265e2f: function(arg0) {
            let result;
            try {
                result = arg0 instanceof HTMLCanvasElement;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_HtmlElement_06240f2f56c5aa38: function(arg0) {
            let result;
            try {
                result = arg0 instanceof HTMLElement;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_HtmlInputElement_bda489491ec43f55: function(arg0) {
            let result;
            try {
                result = arg0 instanceof HTMLInputElement;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_HtmlSelectElement_c04e40f7b4f30371: function(arg0) {
            let result;
            try {
                result = arg0 instanceof HTMLSelectElement;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_IdbDatabase_3aa845c40db769ab: function(arg0) {
            let result;
            try {
                result = arg0 instanceof IDBDatabase;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_IdbFactory_12b7dd39049615aa: function(arg0) {
            let result;
            try {
                result = arg0 instanceof IDBFactory;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_IdbOpenDbRequest_ff0f38436362f089: function(arg0) {
            let result;
            try {
                result = arg0 instanceof IDBOpenDBRequest;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_IdbRequest_59c3c273017903c5: function(arg0) {
            let result;
            try {
                result = arg0 instanceof IDBRequest;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_IdbTransaction_f43c5447dfe19885: function(arg0) {
            let result;
            try {
                result = arg0 instanceof IDBTransaction;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_IntersectionObserverEntry_87a3c7ba3367fb89: function(arg0) {
            let result;
            try {
                result = arg0 instanceof IntersectionObserverEntry;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_Node_827ba6327b474db0: function(arg0) {
            let result;
            try {
                result = arg0 instanceof Node;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_Object_57e019c1cdecffa7: function(arg0) {
            let result;
            try {
                result = arg0 instanceof Object;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_Promise_ae604348054a7a8a: function(arg0) {
            let result;
            try {
                result = arg0 instanceof Promise;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_ShadowRoot_fa832065f680c18c: function(arg0) {
            let result;
            try {
                result = arg0 instanceof ShadowRoot;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_SharedArrayBuffer_65b4791e10a9880b: function(arg0) {
            let result;
            try {
                result = arg0 instanceof SharedArrayBuffer;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_Window_e13d1aa68bf947d7: function(arg0) {
            let result;
            try {
                result = arg0 instanceof Window;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instantiate_0253422d89ec3af9: function(arg0, arg1, arg2) {
            const ret = WebAssembly.instantiate(getArrayU8FromWasm0(arg0, arg1), arg2);
            return ret;
        },
        __wbg_instantiate_94b4b62a19e0dc44: function(arg0, arg1) {
            const ret = WebAssembly.instantiate(arg0, arg1);
            return ret;
        },
        __wbg_isArray_8492a18557f65e14: function(arg0) {
            const ret = Array.isArray(arg0);
            return ret;
        },
        __wbg_isIntersecting_eca7ba3dc90a2178: function(arg0) {
            const ret = arg0.isIntersecting;
            return ret;
        },
        __wbg_is_1cee7bc35f8a4162: function(arg0, arg1) {
            const ret = Object.is(arg0, arg1);
            return ret;
        },
        __wbg_item_4e9694b66c7e40fa: function(arg0, arg1) {
            const ret = arg0.item(arg1 >>> 0);
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_kaiser_lowpass_5b883a49393e948f: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            const ret = arg0.kaiser_lowpass(arg1 >>> 0, arg2, arg3, arg4 >>> 0);
            return ret;
        }, arguments); },
        __wbg_keyPath_d995cac441412f76: function() { return handleError(function (arg0) {
            const ret = arg0.keyPath;
            return ret;
        }, arguments); },
        __wbg_keys_af9da128f37e6614: function(arg0) {
            const ret = Object.keys(arg0);
            return ret;
        },
        __wbg_left_bab5ef66fc631ddd: function(arg0) {
            const ret = arg0.left;
            return ret;
        },
        __wbg_length_6aff8fe3b517f5ec: function(arg0) {
            const ret = arg0.length;
            return ret;
        },
        __wbg_length_72b0ef40489b86ce: function(arg0) {
            const ret = arg0.length;
            return ret;
        },
        __wbg_length_94aad34b79625a4e: function(arg0) {
            const ret = arg0.length;
            return ret;
        },
        __wbg_length_b3541279bd0b4dc0: function(arg0) {
            const ret = arg0.length;
            return ret;
        },
        __wbg_length_b759258cbcb7eee4: function(arg0) {
            const ret = arg0.length;
            return ret;
        },
        __wbg_length_e8413ca13cdeff3c: function(arg0) {
            const ret = arg0.length;
            return ret;
        },
        __wbg_length_f910e4387e9c59ad: function(arg0) {
            const ret = arg0.length;
            return ret;
        },
        __wbg_lineTo_2c3dbd8bcecd834c: function(arg0, arg1, arg2) {
            arg0.lineTo(arg1, arg2);
        },
        __wbg_lineTo_b01b93fd18424e63: function(arg0, arg1, arg2) {
            arg0.lineTo(arg1, arg2);
        },
        __wbg_liveFft_8119beaa01894f1c: function(arg0) {
            const ret = arg0.liveFft;
            return ret;
        },
        __wbg_load_c7c396b78877cd47: function() { return handleError(function (arg0, arg1) {
            const ret = Atomics.load(arg0, arg1 >>> 0);
            return ret;
        }, arguments); },
        __wbg_localStorage_3f6322e6f0b8c1e1: function() { return handleError(function (arg0) {
            const ret = arg0.localStorage;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        }, arguments); },
        __wbg_location_72d44f687d2c143c: function(arg0) {
            const ret = arg0.location;
            return ret;
        },
        __wbg_log10_865e67424d846b4e: function(arg0) {
            const ret = Math.log10(arg0);
            return ret;
        },
        __wbg_lost_9afad54d92a1e3d1: function(arg0) {
            const ret = arg0.lost;
            return ret;
        },
        __wbg_lufs_8868960fe09e0755: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5) {
            const ret = arg0.lufs(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0, arg4, arg5 >>> 0);
            return ret;
        }, arguments); },
        __wbg_mapAsync_5f8cdfee5e730555: function(arg0, arg1) {
            const ret = arg0.mapAsync(arg1 >>> 0);
            return ret;
        },
        __wbg_matchMedia_da469039210a3bc8: function() { return handleError(function (arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.matchMedia(v0);
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        }, arguments); },
        __wbg_matches_5cdfb7819f4a3560: function() { return handleError(function (arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.matches(v0);
            return ret;
        }, arguments); },
        __wbg_matches_8bcc1388bf3e63ba: function(arg0) {
            const ret = arg0.matches;
            return ret;
        },
        __wbg_max_f380c0d6f251e35a: function(arg0, arg1) {
            const ret = Math.max(arg0, arg1);
            return ret;
        },
        __wbg_measureText_3e377d56e0b45c38: function() { return handleError(function (arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.measureText(v0);
            return ret;
        }, arguments); },
        __wbg_memory_2f5aff120a51ddeb: function(arg0) {
            const ret = arg0.memory;
            return ret;
        },
        __wbg_message_f2a6409ed9b3ec6f: function(arg0, arg1) {
            const ret = arg1.message;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_meterFrames_d4d84231163cbad2: function(arg0, arg1) {
            const ret = arg1.meterFrames;
            getDataViewMemory0().setFloat64((arg0 >>> 0) + 8 * 1, isLikeNone(ret) ? 0 : ret, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, !isLikeNone(ret), true);
        },
        __wbg_meterTapConnected_3c9a58984b919108: function(arg0) {
            const ret = arg0.meterTapConnected;
            return ret;
        },
        __wbg_min_phase_db_f98c981505b3b789: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            arg0.min_phase_db(arg1 >>> 0, arg2, arg3 >>> 0, arg4 >>> 0);
        }, arguments); },
        __wbg_moveTo_2d75c24cad6b9780: function(arg0, arg1, arg2) {
            arg0.moveTo(arg1, arg2);
        },
        __wbg_moveTo_8b7579434e70a030: function(arg0, arg1, arg2) {
            arg0.moveTo(arg1, arg2);
        },
        __wbg_multiEntry_fb1d695930ab5b11: function(arg0) {
            const ret = arg0.multiEntry;
            return ret;
        },
        __wbg_nearest_grid_9dfa21ebd2214327: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5, arg6) {
            arg0.nearest_grid(arg1 >>> 0, arg2 >>> 0, arg3, arg4, arg5, arg6 >>> 0);
        }, arguments); },
        __wbg_new_0_08dd6fc6210b7713: function() {
            const ret = new Date();
            return ret;
        },
        __wbg_new_11f6503499151152: function() { return handleError(function () {
            const ret = new MessageChannel();
            return ret;
        }, arguments); },
        __wbg_new_12418175a4e88b0d: function(arg0, arg1) {
            var v0 = getCachedStringFromWasm0(arg0, arg1);
            const ret = new Error(v0);
            return ret;
        },
        __wbg_new_163b6d825aa54d80: function() { return handleError(function (arg0) {
            const ret = new MutationObserver(arg0);
            return ret;
        }, arguments); },
        __wbg_new_210e06d7fffb4dd3: function() {
            const ret = new WeakMap();
            return ret;
        },
        __wbg_new_280f123eb2a0d55a: function(arg0) {
            const ret = new Float64Array(arg0);
            return ret;
        },
        __wbg_new_2c0f788268b5f9e2: function(arg0) {
            const ret = new Float32Array(arg0);
            return ret;
        },
        __wbg_new_30c547409cd913d2: function() { return handleError(function () {
            const ret = new Path2D();
            return ret;
        }, arguments); },
        __wbg_new_35c84bf0dbd35690: function(arg0) {
            const ret = new Set(arg0);
            return ret;
        },
        __wbg_new_47440762304a86e7: function(arg0) {
            const ret = new Uint8Array(arg0);
            return ret;
        },
        __wbg_new_5f0026d14f72d65c: function(arg0) {
            const ret = new Int32Array(arg0);
            return ret;
        },
        __wbg_new_6c8302ee24a11b7b: function() {
            const ret = new Object();
            return ret;
        },
        __wbg_new_707fb093a71492f9: function(arg0, arg1) {
            try {
                var state0 = {a: arg0, b: arg1};
                var cb0 = (arg0, arg1) => {
                    const a = state0.a;
                    state0.a = 0;
                    try {
                        return wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___js_sys_f4524034c519f5ee___Function_fn_wasm_bindgen_d56e3690386c93e3___JsValue_____wasm_bindgen_d56e3690386c93e3___sys__Undefined___js_sys_f4524034c519f5ee___Function_fn_wasm_bindgen_d56e3690386c93e3___JsValue_____wasm_bindgen_d56e3690386c93e3___sys__Undefined_______true_(a, state0.b, arg0, arg1);
                    } finally {
                        state0.a = a;
                    }
                };
                const ret = new Promise(cb0);
                return ret;
            } finally {
                state0.a = 0;
            }
        },
        __wbg_new_faf1c9a2329cf89c: function() {
            const ret = new Array();
            return ret;
        },
        __wbg_new_from_slice_49c14fa4138cb2dc: function(arg0, arg1) {
            const ret = new Uint32Array(getArrayU32FromWasm0(arg0, arg1));
            return ret;
        },
        __wbg_new_from_slice_4bd4024164ba6f8a: function(arg0, arg1) {
            const ret = new Float64Array(getArrayF64FromWasm0(arg0, arg1));
            return ret;
        },
        __wbg_new_from_slice_583ed92f9846c7db: function(arg0, arg1) {
            const ret = new Float32Array(getArrayF32FromWasm0(arg0, arg1));
            return ret;
        },
        __wbg_new_from_slice_72c2b8e986fd518b: function(arg0, arg1) {
            const ret = new Int32Array(getArrayI32FromWasm0(arg0, arg1));
            return ret;
        },
        __wbg_new_from_slice_b5529499a248b8b0: function(arg0, arg1) {
            const ret = new Uint8Array(getArrayU8FromWasm0(arg0, arg1));
            return ret;
        },
        __wbg_new_typed_f67d2741c99cb848: function(arg0, arg1) {
            try {
                var state0 = {a: arg0, b: arg1};
                var cb0 = (arg0, arg1) => {
                    const a = state0.a;
                    state0.a = 0;
                    try {
                        return wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___js_sys_f4524034c519f5ee___Function_fn_wasm_bindgen_d56e3690386c93e3___JsValue_____wasm_bindgen_d56e3690386c93e3___sys__Undefined___js_sys_f4524034c519f5ee___Function_fn_wasm_bindgen_d56e3690386c93e3___JsValue_____wasm_bindgen_d56e3690386c93e3___sys__Undefined_______true_(a, state0.b, arg0, arg1);
                    } finally {
                        state0.a = a;
                    }
                };
                const ret = new Promise(cb0);
                return ret;
            } finally {
                state0.a = 0;
            }
        },
        __wbg_new_with_base_a8077bcd8114e58e: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            var v0 = getCachedStringFromWasm0(arg0, arg1);
            var v1 = getCachedStringFromWasm0(arg2, arg3);
            const ret = new URL(v0, v1);
            return ret;
        }, arguments); },
        __wbg_new_with_byte_offset_and_length_0449c8b02235ea1c: function(arg0, arg1, arg2) {
            const ret = new Uint8Array(arg0, arg1 >>> 0, arg2 >>> 0);
            return ret;
        },
        __wbg_new_with_byte_offset_and_length_57a670237888b2dc: function(arg0, arg1, arg2) {
            const ret = new Int32Array(arg0, arg1 >>> 0, arg2 >>> 0);
            return ret;
        },
        __wbg_new_with_byte_offset_and_length_697744bd5b98056c: function(arg0, arg1, arg2) {
            const ret = new Float64Array(arg0, arg1 >>> 0, arg2 >>> 0);
            return ret;
        },
        __wbg_new_with_byte_offset_and_length_fbd6f33ccf0a4155: function(arg0, arg1, arg2) {
            const ret = new Float32Array(arg0, arg1 >>> 0, arg2 >>> 0);
            return ret;
        },
        __wbg_new_with_event_init_dict_33a1d43256e86b28: function() { return handleError(function (arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg0, arg1);
            const ret = new Event(v0, arg2);
            return ret;
        }, arguments); },
        __wbg_new_with_length_5291d22f077a937f: function(arg0) {
            const ret = new Float64Array(arg0 >>> 0);
            return ret;
        },
        __wbg_new_with_length_86004102e0edb254: function(arg0) {
            const ret = new Uint8Array(arg0 >>> 0);
            return ret;
        },
        __wbg_new_with_length_b48048cd23ad86d6: function(arg0) {
            const ret = new Float32Array(arg0 >>> 0);
            return ret;
        },
        __wbg_new_with_options_4ed189f463832279: function() { return handleError(function (arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg0, arg1);
            const ret = new Worker(v0, arg2);
            return ret;
        }, arguments); },
        __wbg_new_with_options_7ed517cd4c38074b: function() { return handleError(function (arg0, arg1) {
            const ret = new IntersectionObserver(arg0, arg1);
            return ret;
        }, arguments); },
        __wbg_new_with_path_string_ad2864486fb62ed5: function() { return handleError(function (arg0, arg1) {
            var v0 = getCachedStringFromWasm0(arg0, arg1);
            const ret = new Path2D(v0);
            return ret;
        }, arguments); },
        __wbg_new_with_str_5179e189e3140f0d: function() { return handleError(function (arg0, arg1) {
            var v0 = getCachedStringFromWasm0(arg0, arg1);
            const ret = new URLSearchParams(v0);
            return ret;
        }, arguments); },
        __wbg_new_with_u8_array_sequence_and_options_a0d8de8eb9f04564: function() { return handleError(function (arg0, arg1) {
            const ret = new Blob(arg0, arg1);
            return ret;
        }, arguments); },
        __wbg_nextElementSibling_336af126cfd55cae: function(arg0) {
            const ret = arg0.nextElementSibling;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_nodeType_a48a887263a356ca: function(arg0) {
            const ret = arg0.nodeType;
            return ret;
        },
        __wbg_notify_4da54d239944f783: function() { return handleError(function (arg0, arg1) {
            const ret = Atomics.notify(arg0, arg1 >>> 0);
            return ret;
        }, arguments); },
        __wbg_now_213a163e6d915263: function() {
            const ret = performance.now();
            return ret;
        },
        __wbg_now_6ee7c0d30965adb1: function() {
            const ret = Date.now();
            return ret;
        },
        __wbg_now_ea03cbb2738e8d99: function(arg0) {
            const ret = arg0.now();
            return ret;
        },
        __wbg_objectStoreNames_f83aa824ba455293: function(arg0) {
            const ret = arg0.objectStoreNames;
            return ret;
        },
        __wbg_objectStore_65f221435aed75dd: function() { return handleError(function (arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.objectStore(v0);
            return ret;
        }, arguments); },
        __wbg_observe_5ff7de2d880dd624: function(arg0, arg1) {
            arg0.observe(arg1);
        },
        __wbg_observe_626d6b973afd84d9: function() { return handleError(function (arg0, arg1, arg2) {
            arg0.observe(arg1, arg2);
        }, arguments); },
        __wbg_of_298433cef350a21f: function(arg0) {
            const ret = Array.of(arg0);
            return ret;
        },
        __wbg_of_41ee8331c9d96c81: function(arg0, arg1) {
            const ret = Array.of(arg0, arg1);
            return ret;
        },
        __wbg_of_77988ea44a842e91: function(arg0, arg1, arg2) {
            const ret = Array.of(arg0, arg1, arg2);
            return ret;
        },
        __wbg_offsetHeight_21d6e8b28e672e97: function(arg0) {
            const ret = arg0.offsetHeight;
            return ret;
        },
        __wbg_offsetTop_7f27ec7da34aeb27: function(arg0) {
            const ret = arg0.offsetTop;
            return ret;
        },
        __wbg_ok_d445f422caac89f0: function(arg0) {
            const ret = arg0.ok;
            return ret;
        },
        __wbg_open_5d919cae3e4366b8: function() { return handleError(function (arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.open(v0);
            return ret;
        }, arguments); },
        __wbg_open_b1138cb9f54a6a35: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.open(v0, arg3 >>> 0);
            return ret;
        }, arguments); },
        __wbg_origin_5795f1e6a81d43ec: function() { return handleError(function (arg0, arg1) {
            const ret = arg1.origin;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        }, arguments); },
        __wbg_pairs_db_sum_5c0a88764844c0d2: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            arg0.pairs_db_sum(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0);
        }, arguments); },
        __wbg_pairs_finish_f68a95056543539d: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5) {
            const ret = arg0.pairs_finish(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0, arg4 >>> 0, arg5);
            return ret;
        }, arguments); },
        __wbg_pairs_load_ddcad5c8e5bb873f: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9, arg10, arg11, arg12) {
            const ret = arg0.pairs_load(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0, arg4 >>> 0, arg5 >>> 0, arg6 >>> 0, arg7 >>> 0, arg8 >>> 0, arg9 >>> 0, arg10 >>> 0, arg11 >>> 0, arg12 >>> 0);
            return ret;
        }, arguments); },
        __wbg_parentElement_b1655923a4bc78d9: function(arg0) {
            const ret = arg0.parentElement;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_parentNode_ebd198b217956901: function(arg0) {
            const ret = arg0.parentNode;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_parseFloat_948bf5c53872a745: function(arg0, arg1) {
            var v0 = getCachedStringFromWasm0(arg0, arg1);
            const ret = parseFloat(v0);
            return ret;
        },
        __wbg_parse_bec202ef049d30e3: function() { return handleError(function (arg0, arg1) {
            var v0 = getCachedStringFromWasm0(arg0, arg1);
            const ret = JSON.parse(v0);
            return ret;
        }, arguments); },
        __wbg_pathname_efeeaed544907c39: function() { return handleError(function (arg0, arg1) {
            const ret = arg1.pathname;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        }, arguments); },
        __wbg_paused_72ec69c6ef274ba0: function(arg0) {
            const ret = arg0.paused;
            return ret;
        },
        __wbg_popErrorScope_2e41987df89e1b09: function(arg0) {
            const ret = arg0.popErrorScope();
            return ret;
        },
        __wbg_port1_39fd5a88849cb361: function(arg0) {
            const ret = arg0.port1;
            return ret;
        },
        __wbg_port2_6c9b458a27d7a9ec: function(arg0) {
            const ret = arg0.port2;
            return ret;
        },
        __wbg_postMessage_7497593c4a9bad5d: function() { return handleError(function (arg0, arg1) {
            arg0.postMessage(arg1);
        }, arguments); },
        __wbg_postMessage_9c8912f2fde71af5: function() { return handleError(function (arg0, arg1, arg2) {
            arg0.postMessage(arg1, arg2);
        }, arguments); },
        __wbg_postMessage_bb6d60d8852b327f: function() { return handleError(function (arg0, arg1, arg2) {
            arg0.postMessage(arg1, arg2);
        }, arguments); },
        __wbg_postMessage_c7c3efeab94fa564: function() { return handleError(function (arg0, arg1) {
            arg0.postMessage(arg1);
        }, arguments); },
        __wbg_pow_863ab83914c32427: function(arg0, arg1) {
            const ret = Math.pow(arg0, arg1);
            return ret;
        },
        __wbg_previousElementSibling_a6124c314013df45: function(arg0) {
            const ret = arg0.previousElementSibling;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_prompt_be81c33bdaa59cb4: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5) {
            var v0 = getCachedStringFromWasm0(arg2, arg3);
            var v1 = getCachedStringFromWasm0(arg4, arg5);
            const ret = arg1.prompt(v0, v1);
            var ptr3 = isLikeNone(ret) ? 0 : passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            var len3 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len3, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr3, true);
        }, arguments); },
        __wbg_prototypesetcall_252d83ed817b27c3: function(arg0, arg1, arg2) {
            Float64Array.prototype.set.call(getArrayF64FromWasm0(arg0, arg1), arg2);
        },
        __wbg_prototypesetcall_834ef89793389d58: function(arg0, arg1, arg2) {
            Int32Array.prototype.set.call(getArrayI32FromWasm0(arg0, arg1), arg2);
        },
        __wbg_prototypesetcall_bbd428f999d16198: function(arg0, arg1, arg2) {
            Uint8Array.prototype.set.call(getArrayU8FromWasm0(arg0, arg1), arg2);
        },
        __wbg_prototypesetcall_cdfae22d90b032cf: function(arg0, arg1, arg2) {
            Float32Array.prototype.set.call(getArrayF32FromWasm0(arg0, arg1), arg2);
        },
        __wbg_pushErrorScope_9d0ce7362f2429b8: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.pushErrorScope(v0);
        },
        __wbg_push_21a3ecbc3ed077b5: function(arg0, arg1) {
            const ret = arg0.push(arg1);
            return ret;
        },
        __wbg_put_d23e5581fb5649e7: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = arg0.put(arg1, arg2);
            return ret;
        }, arguments); },
        __wbg_put_de0df0a4a4ff99ff: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.put(arg1);
            return ret;
        }, arguments); },
        __wbg_quadraticCurveTo_038d6859ed01e165: function(arg0, arg1, arg2, arg3, arg4) {
            arg0.quadraticCurveTo(arg1, arg2, arg3, arg4);
        },
        __wbg_querySelectorAll_2e8abd9a043a59cf: function() { return handleError(function (arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.querySelectorAll(v0);
            return ret;
        }, arguments); },
        __wbg_querySelectorAll_c5a9437f26aa1dd4: function() { return handleError(function (arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.querySelectorAll(v0);
            return ret;
        }, arguments); },
        __wbg_querySelector_1bb510490c275978: function() { return handleError(function (arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.querySelector(v0);
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        }, arguments); },
        __wbg_querySelector_af13a468ff5993e7: function() { return handleError(function (arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.querySelector(v0);
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        }, arguments); },
        __wbg_queueMicrotask_843aafe15bfde377: function(arg0) {
            queueMicrotask(arg0);
        },
        __wbg_queueMicrotask_ecc9d783687d74a2: function(arg0) {
            const ret = arg0.queueMicrotask;
            return ret;
        },
        __wbg_queue_d170bba39c896de4: function(arg0) {
            const ret = arg0.queue;
            return ret;
        },
        __wbg_random_1dc2190386c510d2: function() {
            const ret = Math.random();
            return ret;
        },
        __wbg_recoveryPromise_ba83dc50a0ec98e3: function(arg0) {
            const ret = arg0.recoveryPromise;
            return ret;
        },
        __wbg_rect_ffe41e6090cab5a9: function(arg0, arg1, arg2, arg3, arg4) {
            arg0.rect(arg1, arg2, arg3, arg4);
        },
        __wbg_removeAttribute_ccfe4280b03351c5: function() { return handleError(function (arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.removeAttribute(v0);
        }, arguments); },
        __wbg_removeEventListener_350c9cbb9cae4390: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.removeEventListener(v0, arg3);
        }, arguments); },
        __wbg_removeEventListener_f24c21b2a997f6f5: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.removeEventListener(v0, arg3, arg4 !== 0);
        }, arguments); },
        __wbg_removeProperty_6f4bb7cb64ab039a: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            var v0 = getCachedStringFromWasm0(arg2, arg3);
            const ret = arg1.removeProperty(v0);
            const ptr2 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len2 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len2, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr2, true);
        }, arguments); },
        __wbg_remove_0f9eede5c701ab25: function() { return handleError(function (arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.remove(v0);
        }, arguments); },
        __wbg_remove_2550ded662e2a6da: function(arg0) {
            arg0.remove();
        },
        __wbg_remove_7712409e98b9dde8: function(arg0) {
            arg0.remove();
        },
        __wbg_render_channel_e14de55dc3e65114: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5) {
            const ret = arg0.render_channel(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0, arg4 >>> 0, arg5 >>> 0);
            return ret;
        }, arguments); },
        __wbg_requestAnimationFrame_91cb0d2a59e36d09: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.requestAnimationFrame(arg1);
            return ret;
        }, arguments); },
        __wbg_resolve_7beb272f3dce1fba: function(arg0) {
            const ret = Promise.resolve(arg0);
            return ret;
        },
        __wbg_respond_c12896524bcd36e3: function() { return handleError(function (arg0, arg1) {
            arg0.respond(arg1 >>> 0);
        }, arguments); },
        __wbg_restore_33f846fc86da93e6: function(arg0) {
            arg0.restore();
        },
        __wbg_result_845e36929dec6ae2: function() { return handleError(function (arg0) {
            const ret = arg0.result;
            return ret;
        }, arguments); },
        __wbg_revokeObjectURL_f9d2a66eb0a19e70: function() { return handleError(function (arg0, arg1) {
            var v0 = getCachedStringFromWasm0(arg0, arg1);
            URL.revokeObjectURL(v0);
        }, arguments); },
        __wbg_room_filter_9eaa241094a9c891: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5, arg6) {
            arg0.room_filter(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0, arg4 >>> 0, arg5, arg6 >>> 0);
        }, arguments); },
        __wbg_room_pair_5ce4ad497b5b8fe1: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9, arg10, arg11, arg12, arg13) {
            arg0.room_pair(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0, arg4 >>> 0, arg5 >>> 0, arg6 >>> 0, arg7, arg8 >>> 0, arg9 >>> 0, arg10, arg11 >>> 0, arg12 >>> 0, arg13 >>> 0);
        }, arguments); },
        __wbg_rotate_17269d3f51cbd301: function() { return handleError(function (arg0, arg1) {
            arg0.rotate(arg1);
        }, arguments); },
        __wbg_roundRect_89802841d73deddd: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5) {
            arg0.roundRect(arg1, arg2, arg3, arg4, arg5);
        }, arguments); },
        __wbg_round_a32c1927800c2d9f: function(arg0) {
            const ret = Math.round(arg0);
            return ret;
        },
        __wbg_sampleRate_d2701a05b2b30e78: function(arg0) {
            const ret = arg0.sampleRate;
            return ret;
        },
        __wbg_save_d830a68e360b3f40: function(arg0) {
            arg0.save();
        },
        __wbg_scale_519a1cf65e323c1e: function() { return handleError(function (arg0, arg1, arg2) {
            arg0.scale(arg1, arg2);
        }, arguments); },
        __wbg_scrollTo_f8088cc7553361fb: function(arg0, arg1, arg2) {
            arg0.scrollTo(arg1, arg2);
        },
        __wbg_scrollX_57e08a1b29949d83: function() { return handleError(function (arg0) {
            const ret = arg0.scrollX;
            return ret;
        }, arguments); },
        __wbg_scrollY_a3e68b3bd91241f3: function() { return handleError(function (arg0) {
            const ret = arg0.scrollY;
            return ret;
        }, arguments); },
        __wbg_selectedIndex_fcf0b4d4e863474c: function(arg0) {
            const ret = arg0.selectedIndex;
            return ret;
        },
        __wbg_setAttribute_5fe717852975bc3c: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            var v1 = getCachedStringFromWasm0(arg3, arg4);
            arg0.setAttribute(v0, v1);
        }, arguments); },
        __wbg_setBindGroup_d866f917f9088694: function(arg0, arg1, arg2) {
            arg0.setBindGroup(arg1 >>> 0, arg2);
        },
        __wbg_setInterval_ef738bbfe8cc0974: function() { return handleError(function (arg0, arg1) {
            const ret = setInterval(arg0, arg1);
            return ret;
        }, arguments); },
        __wbg_setItem_66fd7caf4baf860d: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            var v1 = getCachedStringFromWasm0(arg3, arg4);
            arg0.setItem(v0, v1);
        }, arguments); },
        __wbg_setLineDash_4546ca3b51994263: function() { return handleError(function (arg0, arg1) {
            arg0.setLineDash(arg1);
        }, arguments); },
        __wbg_setPipeline_e9bcd17583676e9f: function(arg0, arg1) {
            arg0.setPipeline(arg1);
        },
        __wbg_setProperty_7aa282a8694fc8fb: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            var v1 = getCachedStringFromWasm0(arg3, arg4);
            arg0.setProperty(v0, v1);
        }, arguments); },
        __wbg_setTime_e4be071c8c8bf5b5: function(arg0, arg1) {
            const ret = arg0.setTime(arg1);
            return ret;
        },
        __wbg_setTimeout_55b22ba23eb7526a: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            const ret = arg0.setTimeout(arg1, arg2, arg3);
            return ret;
        }, arguments); },
        __wbg_setTimeout_7cb1d162df59ce43: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = arg0.setTimeout(arg1, arg2);
            return ret;
        }, arguments); },
        __wbg_setTimeout_98d9e1ec0fa68b48: function() { return handleError(function (arg0, arg1) {
            const ret = setTimeout(arg0, arg1);
            return ret;
        }, arguments); },
        __wbg_setTransform_f7ed50ca04800cc1: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5, arg6) {
            arg0.setTransform(arg1, arg2, arg3, arg4, arg5, arg6);
        }, arguments); },
        __wbg_set_3912bdb7f7ef34c4: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = Reflect.set(arg0, arg1, arg2);
            return ret;
        }, arguments); },
        __wbg_set_3c1207c96e9b3d46: function(arg0, arg1, arg2) {
            arg0.set(arg1, arg2 >>> 0);
        },
        __wbg_set_47dca104fe69d45e: function(arg0, arg1, arg2) {
            arg0.set(getArrayI32FromWasm0(arg1, arg2));
        },
        __wbg_set_67d72bc237c04ef0: function(arg0, arg1, arg2) {
            arg0.set(getArrayU8FromWasm0(arg1, arg2));
        },
        __wbg_set_80275bc2d2b1b3b5: function(arg0, arg1, arg2) {
            arg0.set(getArrayF64FromWasm0(arg1, arg2));
        },
        __wbg_set_80951baa5637e8cb: function(arg0, arg1, arg2) {
            arg0.set(getArrayF32FromWasm0(arg1, arg2));
        },
        __wbg_set_97747964ef13481b: function(arg0, arg1, arg2) {
            arg0.set(arg1, arg2 >>> 0);
        },
        __wbg_set_a208a875e9652752: function(arg0, arg1, arg2) {
            const ret = arg0.set(arg1, arg2);
            return ret;
        },
        __wbg_set_attribute_filter_41a90d35510497df: function(arg0, arg1) {
            arg0.attributeFilter = arg1;
        },
        __wbg_set_attributes_518aed403ed50fc8: function(arg0, arg1) {
            arg0.attributes = arg1 !== 0;
        },
        __wbg_set_auto_increment_60ffaee7acd27dfe: function(arg0, arg1) {
            arg0.autoIncrement = arg1 !== 0;
        },
        __wbg_set_bubbles_6a7e974cbc913371: function(arg0, arg1) {
            arg0.bubbles = arg1 !== 0;
        },
        __wbg_set_capture_7716b43e84bc97ec: function(arg0, arg1) {
            arg0.capture = arg1 !== 0;
        },
        __wbg_set_character_data_60d2063e40ec4461: function(arg0, arg1) {
            arg0.characterData = arg1 !== 0;
        },
        __wbg_set_checked_28a71bede4462358: function(arg0, arg1) {
            arg0.checked = arg1 !== 0;
        },
        __wbg_set_child_list_b08b7d5e3fe7be3d: function(arg0, arg1) {
            arg0.childList = arg1 !== 0;
        },
        __wbg_set_className_4fe81083cad11bf1: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.className = v0;
        },
        __wbg_set_ctf_ref_e93ce673a0f562f0: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            arg0.set_ctf_ref(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0, arg4 >>> 0);
        }, arguments); },
        __wbg_set_f654e20514e065c0: function(arg0, arg1, arg2) {
            arg0.set(arg1, arg2 >>> 0);
        },
        __wbg_set_fillStyle_aa9f8e3e812caeff: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.fillStyle = v0;
        },
        __wbg_set_fillStyle_e70b9123d2065358: function(arg0, arg1) {
            arg0.fillStyle = arg1;
        },
        __wbg_set_font_6af1c0d85e8bb479: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.font = v0;
        },
        __wbg_set_globalAlpha_73a46bf527cbd549: function(arg0, arg1) {
            arg0.globalAlpha = arg1;
        },
        __wbg_set_height_403ab6eba9e57b09: function(arg0, arg1) {
            arg0.height = arg1 >>> 0;
        },
        __wbg_set_id_5c193a9f21ed819c: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.id = v0;
        },
        __wbg_set_index_14b880bf710fd351: function(arg0, arg1, arg2) {
            arg0[arg1 >>> 0] = arg2;
        },
        __wbg_set_innerHTML_2533bf7f0af082d9: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.innerHTML = v0;
        },
        __wbg_set_key_path_ac7b4820d3cb3cfb: function(arg0, arg1) {
            arg0.keyPath = arg1;
        },
        __wbg_set_lastMeterTs_ef060a9eef0059d3: function(arg0, arg1) {
            arg0.lastMeterTs = arg1;
        },
        __wbg_set_lastMeterTs_f093ab679d4df323: function(arg0, arg1) {
            arg0.lastMeterTs = arg1;
        },
        __wbg_set_lineCap_0bd7979a34c423bf: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.lineCap = v0;
        },
        __wbg_set_lineJoin_185f8ba69883ce7c: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.lineJoin = v0;
        },
        __wbg_set_lineWidth_70f6b7a2138d3d4b: function(arg0, arg1) {
            arg0.lineWidth = arg1;
        },
        __wbg_set_meterFrames_d08b982802150ab4: function(arg0, arg1) {
            arg0.meterFrames = arg1;
        },
        __wbg_set_multi_entry_5e9db02c003a5f0e: function(arg0, arg1) {
            arg0.multiEntry = arg1 !== 0;
        },
        __wbg_set_name_731b7c0bf1f7bc5b: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.name = v0;
        },
        __wbg_set_name_c0ee75239cb2f375: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.name = v0;
        },
        __wbg_set_nodeValue_346db2c9bfbfaa83: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.nodeValue = v0;
        },
        __wbg_set_onabort_dd159a7446af3b8a: function(arg0, arg1) {
            arg0.onabort = arg1;
        },
        __wbg_set_once_2550ac503c5342de: function(arg0, arg1) {
            arg0.once = arg1 !== 0;
        },
        __wbg_set_oncomplete_4bbf5d679403391a: function(arg0, arg1) {
            arg0.oncomplete = arg1;
        },
        __wbg_set_onerror_6df56c0523a3aecd: function(arg0, arg1) {
            arg0.onerror = arg1;
        },
        __wbg_set_onerror_750caba9ebca10cd: function(arg0, arg1) {
            arg0.onerror = arg1;
        },
        __wbg_set_onerror_df9833d4d96844e0: function(arg0, arg1) {
            arg0.onerror = arg1;
        },
        __wbg_set_onmessage_1bce9cebc694c4ac: function(arg0, arg1) {
            arg0.onmessage = arg1;
        },
        __wbg_set_onmessage_23c08c20b66f8667: function(arg0, arg1) {
            arg0.onmessage = arg1;
        },
        __wbg_set_onmessage_97480d05de7c928a: function(arg0, arg1) {
            arg0.onmessage = arg1;
        },
        __wbg_set_onmessageerror_c9508f47248e04cd: function(arg0, arg1) {
            arg0.onmessageerror = arg1;
        },
        __wbg_set_onsuccess_3523e823f07bced8: function(arg0, arg1) {
            arg0.onsuccess = arg1;
        },
        __wbg_set_onupgradeneeded_56c5aa66c46c55a1: function(arg0, arg1) {
            arg0.onupgradeneeded = arg1;
        },
        __wbg_set_onversionchange_2814f252af06517a: function(arg0, arg1) {
            arg0.onversionchange = arg1;
        },
        __wbg_set_passive_c81e9405045e5ae8: function(arg0, arg1) {
            arg0.passive = arg1 !== 0;
        },
        __wbg_set_root_8d7d9e3bad29c1b5: function(arg0, arg1) {
            arg0.root = arg1;
        },
        __wbg_set_root_margin_8036fa620570cc8a: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.rootMargin = v0;
        },
        __wbg_set_scrollTop_04fb2517828073d8: function(arg0, arg1) {
            arg0.scrollTop = arg1;
        },
        __wbg_set_scrollTop_b08a231c65b59fea: function(arg0, arg1) {
            arg0.scrollTop = arg1;
        },
        __wbg_set_smoothingTimeConstant_22c91fa934935136: function(arg0, arg1) {
            arg0.smoothingTimeConstant = arg1;
        },
        __wbg_set_strokeStyle_9c2729e9b160cf0e: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.strokeStyle = v0;
        },
        __wbg_set_strokeStyle_aa3a3ba7f18674e1: function(arg0, arg1) {
            arg0.strokeStyle = arg1;
        },
        __wbg_set_subtree_5120a65c66e3fa32: function(arg0, arg1) {
            arg0.subtree = arg1 !== 0;
        },
        __wbg_set_textAlign_0724089ebc24df53: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.textAlign = v0;
        },
        __wbg_set_textBaseline_c5c697475f42ab3f: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.textBaseline = v0;
        },
        __wbg_set_textContent_b11854f3557883d6: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.textContent = v0;
        },
        __wbg_set_type_e11cba1c01ce280d: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.type = v0;
        },
        __wbg_set_unique_94d2529c8550246c: function(arg0, arg1) {
            arg0.unique = arg1 !== 0;
        },
        __wbg_set_value_24876ec614585c27: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            arg0.value = v0;
        },
        __wbg_set_wedgeLastSampleTs_879a3eb1c5f697f7: function(arg0, arg1) {
            arg0.wedgeLastSampleTs = arg1;
        },
        __wbg_set_width_70125204d7bba716: function(arg0, arg1) {
            arg0.width = arg1 >>> 0;
        },
        __wbg_sin_039bc9e05121ce51: function(arg0) {
            const ret = Math.sin(arg0);
            return ret;
        },
        __wbg_sinkTransitionInFlight_3acf4e9aae169b13: function(arg0) {
            const ret = arg0.sinkTransitionInFlight;
            return ret;
        },
        __wbg_size_4b2d4697501c50f4: function(arg0) {
            const ret = arg0.size;
            return ret;
        },
        __wbg_slice_1c16f7cd7e0740d2: function(arg0, arg1, arg2) {
            const ret = arg0.slice(arg1 >>> 0, arg2 >>> 0);
            return ret;
        },
        __wbg_slice_2f01cbeec5a827e9: function(arg0, arg1) {
            const ret = arg1.slice();
            const ptr1 = passArrayJsValueToWasm0(ret, wasm.__wbindgen_malloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_slice_431929f987904615: function(arg0, arg1) {
            const ret = arg0.slice(arg1 >>> 0);
            return ret;
        },
        __wbg_slice_a3eb39dffc06fed0: function(arg0, arg1, arg2) {
            const ret = arg0.slice(arg1 >>> 0, arg2 >>> 0);
            return ret;
        },
        __wbg_slice_a8ed138bf9996444: function(arg0, arg1, arg2) {
            const ret = arg0.slice(arg1 >>> 0, arg2 >>> 0);
            return ret;
        },
        __wbg_smooth_gaussian_octave_d3af4d2f4ca15732: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            arg0.smooth_gaussian_octave(arg1 >>> 0, arg2 >>> 0, arg3, arg4 >>> 0);
        }, arguments); },
        __wbg_state_217b4def77aad948: function(arg0) {
            const ret = arg0.state;
            return ret;
        },
        __wbg_static_accessor_GLOBAL_5b59c807dad946c8: function() {
            const ret = typeof global === 'undefined' ? undefined : global;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_static_accessor_GLOBAL_THIS_50347cf7bb427660: function() {
            const ret = typeof globalThis === 'undefined' ? undefined : globalThis;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_static_accessor_SELF_88fdba72e177fcf4: function() {
            const ret = typeof self === 'undefined' ? undefined : self;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_static_accessor_WINDOW_7cd050778d82f47e: function() {
            const ret = typeof window === 'undefined' ? undefined : window;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_status_0fed74405016c7f5: function(arg0) {
            const ret = arg0.status;
            return ret;
        },
        __wbg_store_198f37343e056623: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = Atomics.store(arg0, arg1 >>> 0, arg2);
            return ret;
        }, arguments); },
        __wbg_stringify_8c954a9f5b5d382c: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = JSON.stringify(arg0, arg1, arg2);
            return ret;
        }, arguments); },
        __wbg_stringify_ccda0a9728d9522a: function() { return handleError(function (arg0) {
            const ret = JSON.stringify(arg0);
            return ret;
        }, arguments); },
        __wbg_strokeRect_5b3df7c86cd46675: function(arg0, arg1, arg2, arg3, arg4) {
            arg0.strokeRect(arg1, arg2, arg3, arg4);
        },
        __wbg_stroke_86d07356787ed928: function(arg0) {
            arg0.stroke();
        },
        __wbg_stroke_e85c9777baa7f895: function(arg0, arg1) {
            arg0.stroke(arg1);
        },
        __wbg_style_847235b933a84fcb: function(arg0) {
            const ret = arg0.style;
            return ret;
        },
        __wbg_subarray_86403787b8830092: function(arg0, arg1, arg2) {
            const ret = arg0.subarray(arg1 >>> 0, arg2 >>> 0);
            return ret;
        },
        __wbg_subarray_a5811154b417afba: function(arg0, arg1, arg2) {
            const ret = arg0.subarray(arg1 >>> 0, arg2 >>> 0);
            return ret;
        },
        __wbg_submit_10ec5c14a78f4a9b: function(arg0, arg1) {
            arg0.submit(arg1);
        },
        __wbg_tagName_254043c3b5410e9c: function(arg0, arg1) {
            const ret = arg1.tagName;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_target_433ee26da44f4cd2: function(arg0) {
            const ret = arg0.target;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_target_8b30d41686509a51: function(arg0) {
            const ret = arg0.target;
            return ret;
        },
        __wbg_terminate_21f3a040a2494e15: function(arg0) {
            arg0.terminate();
        },
        __wbg_textContent_8415c96d207c9647: function(arg0, arg1) {
            const ret = arg1.textContent;
            var ptr1 = isLikeNone(ret) ? 0 : passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            var len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_then_50c4cf7c4d3bbb80: function(arg0, arg1, arg2) {
            const ret = arg0.then(arg1, arg2);
            return ret;
        },
        __wbg_then_e2c8d38f1d0ac48e: function(arg0, arg1) {
            const ret = arg0.then(arg1);
            return ret;
        },
        __wbg_toFixed_93da13b8fe3aced2: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.toFixed(arg1);
            return ret;
        }, arguments); },
        __wbg_toISOString_dfa2fd6a21d2de64: function(arg0) {
            const ret = arg0.toISOString();
            return ret;
        },
        __wbg_toLocaleString_ee1591b07b52d599: function(arg0, arg1, arg2) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.toLocaleString(v0);
            return ret;
        },
        __wbg_toggle_4a2ca2ebdd25dd0c: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            var v0 = getCachedStringFromWasm0(arg1, arg2);
            const ret = arg0.toggle(v0, arg3 !== 0);
            return ret;
        }, arguments); },
        __wbg_top_30d1c216e846c066: function(arg0) {
            const ret = arg0.top;
            return ret;
        },
        __wbg_trackLoaded_b0afcdc8f47dea98: function(arg0) {
            const ret = arg0.trackLoaded;
            return ret;
        },
        __wbg_transaction_a6a290c1d41b0b92: function(arg0) {
            const ret = arg0.transaction;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_transaction_dfd9ef34ece0e247: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = arg0.transaction(arg1, __wbindgen_enum_IdbTransactionMode[arg2]);
            return ret;
        }, arguments); },
        __wbg_translate_863becc70b1bea57: function() { return handleError(function (arg0, arg1, arg2) {
            arg0.translate(arg1, arg2);
        }, arguments); },
        __wbg_unique_1d246d1b8108a890: function(arg0) {
            const ret = arg0.unique;
            return ret;
        },
        __wbg_unmap_4c2b0c8c7868a758: function(arg0) {
            arg0.unmap();
        },
        __wbg_unobserve_304b3fd08e2e7d5e: function(arg0, arg1) {
            arg0.unobserve(arg1);
        },
        __wbg_valueOf_74d4b55c6706dfac: function(arg0) {
            const ret = arg0.valueOf();
            return ret;
        },
        __wbg_value_6a8c75e3417f13c9: function(arg0, arg1) {
            const ret = arg1.value;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_value_e81cbe260e58a606: function(arg0, arg1) {
            const ret = arg1.value;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_view_c45f70efa6c553f2: function(arg0) {
            const ret = arg0.view;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_visibleCurves_c5f8e2dfbd06d5ce: function(arg0) {
            const ret = arg0.visibleCurves;
            return ret;
        },
        __wbg_waitAsync_356446c3d270fc7d: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = Atomics.waitAsync(arg0, arg1 >>> 0, arg2);
            return ret;
        }, arguments); },
        __wbg_warn_5349bfd228befa39: function(arg0, arg1) {
            var v0 = getCachedStringFromWasm0(arg0, arg1);
            console.warn(v0);
        },
        __wbg_wedgeLastSampleTs_c383baecdd0186e4: function(arg0) {
            const ret = arg0.wedgeLastSampleTs;
            return ret;
        },
        __wbg_wedged_5d9a5d8121863279: function(arg0) {
            const ret = arg0.wedged;
            return ret;
        },
        __wbg_width_7fb9e560b547a36a: function(arg0) {
            const ret = arg0.width;
            return ret;
        },
        __wbg_width_f01d7ebe359b0aab: function(arg0) {
            const ret = arg0.width;
            return ret;
        },
        __wbg_width_f4c1ccb2a4070d6e: function(arg0) {
            const ret = arg0.width;
            return ret;
        },
        __wbg_writeBuffer_6593783a531d0dce: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            arg0.writeBuffer(arg1, arg2 >>> 0, arg3);
        }, arguments); },
        __wbindgen_generic_0000000000000001: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [Externref, Externref, Externref, Externref, Externref, Externref, Externref, Externref], shim_idx: 22, ret: Result(Externref), inner_ret: Some(Result(Externref)) }, mutable: false }) -> Externref`.
            const ret = makeClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__core_6a51abefd5362b2___result__Result_wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue___true_);
            return ret;
        },
        __wbindgen_generic_0000000000000002: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [Externref, Externref], shim_idx: 33, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue______true_);
            return ret;
        },
        __wbindgen_generic_0000000000000003: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [Externref, F64, F64], shim_idx: 38, ret: Externref, inner_ret: Some(Externref) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue__f64__f64__wasm_bindgen_d56e3690386c93e3___JsValue__true_);
            return ret;
        },
        __wbindgen_generic_0000000000000004: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [Externref], shim_idx: 13, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue______true_);
            return ret;
        },
        __wbindgen_generic_0000000000000005: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [Externref], shim_idx: 210, ret: Result(Unit), inner_ret: Some(Result(Unit)) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue__core_6a51abefd5362b2___result__Result_____wasm_bindgen_d56e3690386c93e3___JsError___true_);
            return ret;
        },
        __wbindgen_generic_0000000000000006: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [Externref], shim_idx: 35, ret: Externref, inner_ret: Some(Externref) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__true_);
            return ret;
        },
        __wbindgen_generic_0000000000000007: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [Externref], shim_idx: 35, ret: NamedExternref("Promise<any>"), inner_ret: Some(NamedExternref("Promise<any>")) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__true__34);
            return ret;
        },
        __wbindgen_generic_0000000000000008: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [F64, Externref, Externref], shim_idx: 47, ret: Externref, inner_ret: Some(Externref) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___f64__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__true_);
            return ret;
        },
        __wbindgen_generic_0000000000000009: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [F64, Externref], shim_idx: 49, ret: Externref, inner_ret: Some(Externref) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___f64__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__true_);
            return ret;
        },
        __wbindgen_generic_000000000000000a: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [F64, F64, Externref, Externref], shim_idx: 55, ret: Externref, inner_ret: Some(Externref) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___f64__f64__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__true_);
            return ret;
        },
        __wbindgen_generic_000000000000000b: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [F64, F64, Externref], shim_idx: 57, ret: Externref, inner_ret: Some(Externref) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___f64__f64__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__true_);
            return ret;
        },
        __wbindgen_generic_000000000000000c: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [F64, F64, F64], shim_idx: 59, ret: Externref, inner_ret: Some(Externref) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___f64__f64__f64__wasm_bindgen_d56e3690386c93e3___JsValue__true_);
            return ret;
        },
        __wbindgen_generic_000000000000000d: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [F64, F64], shim_idx: 51, ret: Result(Externref), inner_ret: Some(Result(Externref)) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___f64__f64__core_6a51abefd5362b2___result__Result_wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue___true_);
            return ret;
        },
        __wbindgen_generic_000000000000000e: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [F64, F64], shim_idx: 53, ret: Externref, inner_ret: Some(Externref) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___f64__f64__wasm_bindgen_d56e3690386c93e3___JsValue__true_);
            return ret;
        },
        __wbindgen_generic_000000000000000f: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [F64], shim_idx: 45, ret: Externref, inner_ret: Some(Externref) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___f64__wasm_bindgen_d56e3690386c93e3___JsValue__true_);
            return ret;
        },
        __wbindgen_generic_0000000000000010: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [NamedExternref("AnalyserNode")], shim_idx: 42, ret: F64, inner_ret: Some(F64) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___web_sys_1c81388280ab3aca___features__gen_AnalyserNode__AnalyserNode__f64__true_);
            return ret;
        },
        __wbindgen_generic_0000000000000011: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [NamedExternref("Array<any>")], shim_idx: 40, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___js_sys_f4524034c519f5ee___Array______true_);
            return ret;
        },
        __wbindgen_generic_0000000000000012: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [NamedExternref("Event")], shim_idx: 13, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue______true__45);
            return ret;
        },
        __wbindgen_generic_0000000000000013: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [NamedExternref("Event")], shim_idx: 40, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___js_sys_f4524034c519f5ee___Array______true__46);
            return ret;
        },
        __wbindgen_generic_0000000000000014: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [NamedExternref("IDBVersionChangeEvent")], shim_idx: 40, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___js_sys_f4524034c519f5ee___Array______true__47);
            return ret;
        },
        __wbindgen_generic_0000000000000015: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [NamedExternref("MessageEvent")], shim_idx: 40, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___js_sys_f4524034c519f5ee___Array______true__48);
            return ret;
        },
        __wbindgen_generic_0000000000000016: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [Ref(NamedExternref("Event"))], shim_idx: 7, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures________invoke___web_sys_1c81388280ab3aca___features__gen_Event__Event______true_);
            return ret;
        },
        __wbindgen_generic_0000000000000017: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [], shim_idx: 15, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke_______true_);
            return ret;
        },
        __wbindgen_generic_0000000000000018: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [], shim_idx: 182, ret: Unit, inner_ret: Some(Unit) }, mutable: false }) -> Externref`.
            const ret = makeClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke_______true__2_);
            return ret;
        },
        __wbindgen_generic_0000000000000019: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [], shim_idx: 219, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke_______true__1_);
            return ret;
        },
        __wbindgen_generic_000000000000001a: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [], shim_idx: 61, ret: Externref, inner_ret: Some(Externref) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue__true_);
            return ret;
        },
        __wbindgen_generic_000000000000001b: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [], shim_idx: 61, ret: NamedExternref("Promise<any>"), inner_ret: Some(NamedExternref("Promise<any>")) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue__true__54);
            return ret;
        },
        __wbindgen_generic_000000000000001c: function(arg0) {
            // Cast intrinsic for `F64 -> Externref`.
            const ret = arg0;
            return ret;
        },
        __wbindgen_generic_000000000000001d: function(arg0, arg1) {
            var v0 = getCachedStringFromWasm0(arg0, arg1);
            // Cast intrinsic for `Ref(CachedString) -> Externref`.
            const ret = v0;
            return ret;
        },
        __wbindgen_init_externref_table: function() {
            const table = wasm.__wbindgen_externrefs;
            table.set(0, undefined);
            table.set(1024, undefined);
            table.set(1025, null);
            table.set(1026, true);
            table.set(1027, false);
        },
    };
    return {
        __proto__: null,
        "./ui-core_bg.js": import0,
    };
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke_______true_(arg0, arg1) {
    wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke_______true_(arg0, arg1);
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke_______true__2_(arg0, arg1) {
    wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke_______true__2_(arg0, arg1);
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke_______true__1_(arg0, arg1) {
    wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke_______true__1_(arg0, arg1);
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue__true_(arg0, arg1) {
    const ret = wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue__true_(arg0, arg1);
    return ret;
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue__true__54(arg0, arg1) {
    const ret = wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue__true__54(arg0, arg1);
    return ret;
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue______true_(arg0, arg1, arg2) {
    wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue______true_(arg0, arg1, arg2);
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___js_sys_f4524034c519f5ee___Array______true_(arg0, arg1, arg2) {
    wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___js_sys_f4524034c519f5ee___Array______true_(arg0, arg1, arg2);
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue______true__45(arg0, arg1, arg2) {
    wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue______true__45(arg0, arg1, arg2);
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___js_sys_f4524034c519f5ee___Array______true__46(arg0, arg1, arg2) {
    wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___js_sys_f4524034c519f5ee___Array______true__46(arg0, arg1, arg2);
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___js_sys_f4524034c519f5ee___Array______true__47(arg0, arg1, arg2) {
    wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___js_sys_f4524034c519f5ee___Array______true__47(arg0, arg1, arg2);
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___js_sys_f4524034c519f5ee___Array______true__48(arg0, arg1, arg2) {
    wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___js_sys_f4524034c519f5ee___Array______true__48(arg0, arg1, arg2);
}

function wasm_bindgen_d56e3690386c93e3___convert__closures________invoke___web_sys_1c81388280ab3aca___features__gen_Event__Event______true_(arg0, arg1, arg2) {
    wasm.wasm_bindgen_d56e3690386c93e3___convert__closures________invoke___web_sys_1c81388280ab3aca___features__gen_Event__Event______true_(arg0, arg1, arg2);
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__true_(arg0, arg1, arg2) {
    const ret = wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__true_(arg0, arg1, arg2);
    return ret;
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__true__34(arg0, arg1, arg2) {
    const ret = wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__true__34(arg0, arg1, arg2);
    return ret;
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue__core_6a51abefd5362b2___result__Result_____wasm_bindgen_d56e3690386c93e3___JsError___true_(arg0, arg1, arg2) {
    const ret = wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue__core_6a51abefd5362b2___result__Result_____wasm_bindgen_d56e3690386c93e3___JsError___true_(arg0, arg1, arg2);
    if (ret[1]) {
        throw takeFromExternrefTable0(ret[0]);
    }
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___web_sys_1c81388280ab3aca___features__gen_AnalyserNode__AnalyserNode__f64__true_(arg0, arg1, arg2) {
    const ret = wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___web_sys_1c81388280ab3aca___features__gen_AnalyserNode__AnalyserNode__f64__true_(arg0, arg1, arg2);
    return ret;
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___js_sys_f4524034c519f5ee___Function_fn_wasm_bindgen_d56e3690386c93e3___JsValue_____wasm_bindgen_d56e3690386c93e3___sys__Undefined___js_sys_f4524034c519f5ee___Function_fn_wasm_bindgen_d56e3690386c93e3___JsValue_____wasm_bindgen_d56e3690386c93e3___sys__Undefined_______true_(arg0, arg1, arg2, arg3) {
    wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___js_sys_f4524034c519f5ee___Function_fn_wasm_bindgen_d56e3690386c93e3___JsValue_____wasm_bindgen_d56e3690386c93e3___sys__Undefined___js_sys_f4524034c519f5ee___Function_fn_wasm_bindgen_d56e3690386c93e3___JsValue_____wasm_bindgen_d56e3690386c93e3___sys__Undefined_______true_(arg0, arg1, arg2, arg3);
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue______true_(arg0, arg1, arg2, arg3) {
    wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue______true_(arg0, arg1, arg2, arg3);
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__core_6a51abefd5362b2___result__Result_wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue___true_(arg0, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9) {
    const ret = wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__core_6a51abefd5362b2___result__Result_wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue___true_(arg0, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return takeFromExternrefTable0(ret[0]);
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue__f64__f64__wasm_bindgen_d56e3690386c93e3___JsValue__true_(arg0, arg1, arg2, arg3, arg4) {
    const ret = wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___wasm_bindgen_d56e3690386c93e3___JsValue__f64__f64__wasm_bindgen_d56e3690386c93e3___JsValue__true_(arg0, arg1, arg2, arg3, arg4);
    return ret;
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___f64__wasm_bindgen_d56e3690386c93e3___JsValue__true_(arg0, arg1, arg2) {
    const ret = wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___f64__wasm_bindgen_d56e3690386c93e3___JsValue__true_(arg0, arg1, arg2);
    return ret;
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___f64__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__true_(arg0, arg1, arg2, arg3) {
    const ret = wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___f64__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__true_(arg0, arg1, arg2, arg3);
    return ret;
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___f64__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__true_(arg0, arg1, arg2, arg3, arg4) {
    const ret = wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___f64__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__true_(arg0, arg1, arg2, arg3, arg4);
    return ret;
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___f64__f64__wasm_bindgen_d56e3690386c93e3___JsValue__true_(arg0, arg1, arg2, arg3) {
    const ret = wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___f64__f64__wasm_bindgen_d56e3690386c93e3___JsValue__true_(arg0, arg1, arg2, arg3);
    return ret;
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___f64__f64__core_6a51abefd5362b2___result__Result_wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue___true_(arg0, arg1, arg2, arg3) {
    const ret = wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___f64__f64__core_6a51abefd5362b2___result__Result_wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue___true_(arg0, arg1, arg2, arg3);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return takeFromExternrefTable0(ret[0]);
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___f64__f64__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__true_(arg0, arg1, arg2, arg3, arg4) {
    const ret = wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___f64__f64__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__true_(arg0, arg1, arg2, arg3, arg4);
    return ret;
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___f64__f64__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__true_(arg0, arg1, arg2, arg3, arg4, arg5) {
    const ret = wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___f64__f64__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__wasm_bindgen_d56e3690386c93e3___JsValue__true_(arg0, arg1, arg2, arg3, arg4, arg5);
    return ret;
}

function wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___f64__f64__f64__wasm_bindgen_d56e3690386c93e3___JsValue__true_(arg0, arg1, arg2, arg3, arg4) {
    const ret = wasm.wasm_bindgen_d56e3690386c93e3___convert__closures_____invoke___f64__f64__f64__wasm_bindgen_d56e3690386c93e3___JsValue__true_(arg0, arg1, arg2, arg3, arg4);
    return ret;
}


const __wbindgen_enum_IdbTransactionMode = ["readonly", "readwrite", "versionchange", "readwriteflush", "cleanup"];


const __wbindgen_enum_ReadableStreamType = ["bytes"];
const IntoUnderlyingByteSourceFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_intounderlyingbytesource_free(ptr, 1));
const IntoUnderlyingSinkFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_intounderlyingsink_free(ptr, 1));
const IntoUnderlyingSourceFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_intounderlyingsource_free(ptr, 1));

function addToExternrefTable0(obj) {
    const idx = wasm.__externref_table_alloc();
    wasm.__wbindgen_externrefs.set(idx, obj);
    return idx;
}

const CLOSURE_DTORS = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(state => wasm.__wbindgen_destroy_closure(state.a, state.b));

function debugString(val) {
    switch (typeof val) {
        // primitive types
        case 'number':
        case 'boolean':
        case 'undefined':
        return `${val}`;
        case 'string':
        return JSON.stringify(val);
        case 'bigint':
        return `${val}n`;
        case 'symbol':
        return val.description !== undefined
            ? `Symbol(${val.description})`
            : 'Symbol';
        case 'function':
        return typeof val.name === 'string' && val.name !== ''
            ? `Function(${val.name})`
            : 'Function';
        case 'object': {
            if (val === null) {
                return 'null';
            }
            // objects
            if (Array.isArray(val)) {
                return '[' + Array.from(val, debugString).join(', ') + ']';
            }
            // errors
            if (val instanceof Error) {
                return `${val.name}: ${val.message}\n${val.stack}`;
            }

            const toStringOutput = toString.call(val);
            // Test for built-in
            const className = /\[object ([^\]]+)\]/.exec(toStringOutput)?.[1];

            // Failed to match the standard '[object ClassName]'
            if (className === undefined) {
                return toStringOutput;
            }
            if (className === 'Object') {
                // we're a user defined class or Object
                // JSON.stringify avoids problems with cycles, and is generally much
                // easier than looping through ownProperties of `val`.
                try {
                    return 'Object(' + JSON.stringify(val) + ')';
                } catch (_) {
                    return 'Object';
                }
            }
            // TODO we could test for more things here, like `Set`s and `Map`s.
            return className;
        }
        // Per MDN: 'This list of values is exhaustive.'
        // https://developer.mozilla.org/en-US/docs/Web/JavaScript/Reference/Operators/typeof#description
    }
}

function getArrayF32FromWasm0(ptr, len) {
    ptr = ptr >>> 0;
    return getFloat32ArrayMemory0().subarray(ptr / 4, ptr / 4 + len);
}

function getArrayF64FromWasm0(ptr, len) {
    ptr = ptr >>> 0;
    return getFloat64ArrayMemory0().subarray(ptr / 8, ptr / 8 + len);
}

function getArrayI32FromWasm0(ptr, len) {
    ptr = ptr >>> 0;
    return getInt32ArrayMemory0().subarray(ptr / 4, ptr / 4 + len);
}

function getArrayU32FromWasm0(ptr, len) {
    ptr = ptr >>> 0;
    return getUint32ArrayMemory0().subarray(ptr / 4, ptr / 4 + len);
}

function getArrayU8FromWasm0(ptr, len) {
    ptr = ptr >>> 0;
    return getUint8ArrayMemory0().subarray(ptr / 1, ptr / 1 + len);
}

function getCachedStringFromWasm0(ptr, len) {
    if (ptr === 0) {
        return getFromExternrefTable0(len);
    } else {
        return getStringFromWasm0(ptr, len);
    }
}

let cachedDataViewMemory0 = null;
function getDataViewMemory0() {
    if (cachedDataViewMemory0 === null || cachedDataViewMemory0.buffer.detached === true || (cachedDataViewMemory0.buffer.detached === undefined && cachedDataViewMemory0.buffer !== wasm.memory.buffer)) {
        cachedDataViewMemory0 = new DataView(wasm.memory.buffer);
    }
    return cachedDataViewMemory0;
}

let cachedFloat32ArrayMemory0 = null;
function getFloat32ArrayMemory0() {
    if (cachedFloat32ArrayMemory0 === null || cachedFloat32ArrayMemory0.byteLength === 0) {
        cachedFloat32ArrayMemory0 = new Float32Array(wasm.memory.buffer);
    }
    return cachedFloat32ArrayMemory0;
}

let cachedFloat64ArrayMemory0 = null;
function getFloat64ArrayMemory0() {
    if (cachedFloat64ArrayMemory0 === null || cachedFloat64ArrayMemory0.byteLength === 0) {
        cachedFloat64ArrayMemory0 = new Float64Array(wasm.memory.buffer);
    }
    return cachedFloat64ArrayMemory0;
}

function getFromExternrefTable0(idx) { return wasm.__wbindgen_externrefs.get(idx); }

let cachedInt32ArrayMemory0 = null;
function getInt32ArrayMemory0() {
    if (cachedInt32ArrayMemory0 === null || cachedInt32ArrayMemory0.byteLength === 0) {
        cachedInt32ArrayMemory0 = new Int32Array(wasm.memory.buffer);
    }
    return cachedInt32ArrayMemory0;
}

function getStringFromWasm0(ptr, len) {
    ptr = ptr >>> 0;
    if (len <= 12) {
        const mem = getUint8ArrayMemory0();
        const end = ptr + len;
        let str = '';
        let i = ptr;
        for (; i + 4 <= end; i += 4) {
            const a = mem[i], b = mem[i + 1], c = mem[i + 2], d = mem[i + 3];
            if ((a | b | c | d) > 0x7F) break;
            str += String.fromCharCode(a, b, c, d);
        }
        for (; i < end; i++) {
            if (mem[i] > 0x7F) break;
            str += String.fromCharCode(mem[i]);
        }
        if (i === end) return str;
    }
    return decodeText(getUint8ArrayMemory0().subarray(ptr, ptr + len));
}

let cachedUint32ArrayMemory0 = null;
function getUint32ArrayMemory0() {
    if (cachedUint32ArrayMemory0 === null || cachedUint32ArrayMemory0.byteLength === 0) {
        cachedUint32ArrayMemory0 = new Uint32Array(wasm.memory.buffer);
    }
    return cachedUint32ArrayMemory0;
}

let cachedUint8ArrayMemory0 = null;
function getUint8ArrayMemory0() {
    if (cachedUint8ArrayMemory0 === null || cachedUint8ArrayMemory0.byteLength === 0) {
        cachedUint8ArrayMemory0 = new Uint8Array(wasm.memory.buffer);
    }
    return cachedUint8ArrayMemory0;
}

function handleError(f, args) {
    try {
        return f.apply(this, args);
    } catch (e) {
        const idx = addToExternrefTable0(e);
        wasm.__wbindgen_exn_store(idx);
        return null;
    }
}

function isLikeNone(x) {
    return x === undefined || x === null;
}

function makeClosure(arg0, arg1, f) {
    const state = { a: arg0, b: arg1, cnt: 1 };
    const real = (...args) => {

        // First up with a closure we increment the internal reference
        // count. This ensures that the Rust closure environment won't
        // be deallocated while we're invoking it.
        state.cnt++;
        try {
            return f(state.a, state.b, ...args);
        } finally {
            real._wbg_cb_unref();
        }
    };
    real._wbg_cb_unref = () => {
        if (--state.cnt === 0) {
            wasm.__wbindgen_destroy_closure(state.a, state.b);
            state.a = 0;
            CLOSURE_DTORS.unregister(state);
        }
    };
    CLOSURE_DTORS.register(real, state, state);
    return real;
}

function makeMutClosure(arg0, arg1, f) {
    const state = { a: arg0, b: arg1, cnt: 1 };
    const real = (...args) => {

        // First up with a closure we increment the internal reference
        // count. This ensures that the Rust closure environment won't
        // be deallocated while we're invoking it.
        state.cnt++;
        const a = state.a;
        state.a = 0;
        try {
            return f(a, state.b, ...args);
        } finally {
            state.a = a;
            real._wbg_cb_unref();
        }
    };
    real._wbg_cb_unref = () => {
        if (--state.cnt === 0) {
            wasm.__wbindgen_destroy_closure(state.a, state.b);
            state.a = 0;
            CLOSURE_DTORS.unregister(state);
        }
    };
    CLOSURE_DTORS.register(real, state, state);
    return real;
}

function passArrayJsValueToWasm0(array, malloc) {
    const ptr = malloc(array.length * 4, 4) >>> 0;
    for (let i = 0; i < array.length; i++) {
        const add = addToExternrefTable0(array[i]);
        getDataViewMemory0().setUint32(ptr + 4 * i, add, true);
    }
    WASM_VECTOR_LEN = array.length;
    return ptr;
}

function passStringToWasm0(arg, malloc, realloc) {
    if (realloc === undefined) {
        const buf = cachedTextEncoder.encode(arg);
        const ptr = malloc(buf.length, 1) >>> 0;
        getUint8ArrayMemory0().subarray(ptr, ptr + buf.length).set(buf);
        WASM_VECTOR_LEN = buf.length;
        return ptr;
    }

    let len = arg.length;
    let ptr = malloc(len, 1) >>> 0;

    const mem = getUint8ArrayMemory0();

    let offset = 0;

    for (; offset < len; offset++) {
        const code = arg.charCodeAt(offset);
        if (code > 0x7F) break;
        mem[ptr + offset] = code;
    }
    if (offset !== len) {
        if (offset !== 0) {
            arg = arg.slice(offset);
        }
        ptr = realloc(ptr, len, len = offset + arg.length * 3, 1) >>> 0;
        const view = getUint8ArrayMemory0().subarray(ptr + offset, ptr + len);
        const ret = cachedTextEncoder.encodeInto(arg, view);

        offset += ret.written;
        ptr = realloc(ptr, len, offset, 1) >>> 0;
    }

    WASM_VECTOR_LEN = offset;
    return ptr;
}

function takeFromExternrefTable0(idx) {
    const value = wasm.__wbindgen_externrefs.get(idx);
    wasm.__externref_table_dealloc(idx);
    return value;
}

let cachedTextDecoder = new TextDecoder('utf-8', { ignoreBOM: true });
cachedTextDecoder.decode();
const MAX_SAFARI_DECODE_BYTES = 2146435072;
let numBytesDecoded = 0;
function decodeText(bytes) {
    numBytesDecoded += bytes.length;
    if (numBytesDecoded >= MAX_SAFARI_DECODE_BYTES) {
        cachedTextDecoder = new TextDecoder('utf-8', { ignoreBOM: true });
        cachedTextDecoder.decode();
        numBytesDecoded = bytes.length;
    }
    return cachedTextDecoder.decode(bytes);
}

const cachedTextEncoder = new TextEncoder();

if (!('encodeInto' in cachedTextEncoder)) {
    cachedTextEncoder.encodeInto = function (arg, view) {
        const buf = cachedTextEncoder.encode(arg);
        view.set(buf);
        return {
            read: arg.length,
            written: buf.length
        };
    };
}

let WASM_VECTOR_LEN = 0;

let wasmModule, wasmInstance, wasm;
function __wbg_finalize_init(instance, module) {
    wasmInstance = instance;
    wasm = instance.exports;
    wasmModule = module;
    cachedDataViewMemory0 = null;
    cachedFloat32ArrayMemory0 = null;
    cachedFloat64ArrayMemory0 = null;
    cachedInt32ArrayMemory0 = null;
    cachedUint32ArrayMemory0 = null;
    cachedUint8ArrayMemory0 = null;
    wasm.__wbindgen_start();
    return wasm;
}

async function __wbg_load(module, imports) {
    if (typeof Response === 'function' && module instanceof Response) {
        if (!module.ok) {
            throw new Error(`failed to fetch Wasm: ${module.status} ${module.statusText} fetching '${module.url}'`);
        }

        if (typeof WebAssembly.instantiateStreaming === 'function') {
            try {
                return await WebAssembly.instantiateStreaming(module, imports);
            } catch (e) {
                const validResponse = expectedResponseType(module.type);

                if (validResponse && module.headers.get('Content-Type') !== 'application/wasm') {
                    console.warn("`WebAssembly.instantiateStreaming` failed because your server does not serve Wasm with `application/wasm` MIME type. Falling back to `WebAssembly.instantiate` which is slower. Original error:\n", e);

                } else { throw e; }
            }
        }

        const bytes = await module.arrayBuffer();
        return await WebAssembly.instantiate(bytes, imports);
    } else {
        const instance = await WebAssembly.instantiate(module, imports);

        if (instance instanceof WebAssembly.Instance) {
            return { instance, module };
        } else {
            return instance;
        }
    }

    function expectedResponseType(type) {
        switch (type) {
            case 'basic': case 'cors': case 'default': return true;
        }
        return false;
    }
}

function initSync(module) {
    if (wasm !== undefined) return wasm;


    if (module !== undefined) {
        if (Object.getPrototypeOf(module) === Object.prototype) {
            ({module} = module)
        } else {
            console.warn('using deprecated parameters for `initSync()`; pass a single object instead')
        }
    }

    const imports = __wbg_get_imports();
    if (!(module instanceof WebAssembly.Module)) {
        module = new WebAssembly.Module(module);
    }
    const instance = new WebAssembly.Instance(module, imports);
    return __wbg_finalize_init(instance, module);
}

let __wbg_init_promise;
async function __wbg_init(module_or_path) {
    if (wasm !== undefined) return wasm;
    if (__wbg_init_promise === undefined) {
        __wbg_init_promise = __wbg_init_once(module_or_path);
        __wbg_init_promise.catch(() => { __wbg_init_promise = undefined; });
    }
    return __wbg_init_promise;
}

async function __wbg_init_once(module_or_path) {

    if (module_or_path !== undefined) {
        if (Object.getPrototypeOf(module_or_path) === Object.prototype) {
            ({module_or_path} = module_or_path)
        } else {
            console.warn('using deprecated parameters for the initialization function; pass a single object instead')
        }
    }

    if (module_or_path === undefined) {
        module_or_path = new URL('ui-core_bg.wasm', import.meta.url);
    }
    const imports = __wbg_get_imports();

    if (typeof module_or_path === 'string' || (typeof Request === 'function' && module_or_path instanceof Request) || (typeof URL === 'function' && module_or_path instanceof URL)) {
        module_or_path = fetch(module_or_path);
    }

    const { instance, module } = await __wbg_load(await module_or_path, imports);

    return __wbg_finalize_init(instance, module);
}

export { initSync, __wbg_init as default };
