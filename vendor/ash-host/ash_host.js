let ashHost = (function(exports) {
    let script_src;
    if (typeof document !== 'undefined' && document.currentScript !== null) {
        script_src = new URL(document.currentScript.src, location.href).toString();
    }

    /**
     * Whether the core should be instantiated with shared memory.
     * @returns {boolean}
     */
    function canShare() {
        const ret = wasm.canShare();
        return ret !== 0;
    }
    exports.canShare = canShare;

    /**
     * Set the worker script URL and the page hooks (`ensureSofaIr`,
     * `ensureRoomSectors`, `resample`, `fetchNpy`, `forgetNpy`, `warn`).
     * @param {string} worker_url
     * @param {any} hooks
     */
    function configure(worker_url, hooks) {
        const ptr0 = passStringToWasm0(worker_url, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.configure(ptr0, len0, hooks);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    exports.configure = configure;

    /**
     * Forget what EQ and gain edits reuse (for tests).
     */
    function dropEdits() {
        wasm.dropEdits();
    }
    exports.dropEdits = dropEdits;

    /**
     * Forget the last generation's results, so the next one rebuilds them.
     */
    function dropReuse() {
        wasm.dropReuse();
    }
    exports.dropReuse = dropReuse;

    /**
     * Whether generations use WebGPU (for tests and benchmarks).
     * @returns {boolean}
     */
    function gpuReady() {
        const ret = wasm.gpuReady();
        return ret !== 0;
    }
    exports.gpuReady = gpuReady;

    /**
     * A copy of the HRIR grid [25][72][2][256] of a listener.
     * @param {any} sofa
     * @param {any} opts
     * @returns {Promise<any>}
     */
    function gridFlat(sofa, opts) {
        const ret = wasm.gridFlat(sofa, opts);
        return ret;
    }
    exports.gridFlat = gridFlat;

    /**
     * BS.1770 integrated loudness, measured in a worker.
     * @param {any} channels
     * @param {number} fs
     * @returns {Promise<number>}
     */
    function lufs(channels, fs) {
        const ret = wasm.lufs(channels, fs);
        return ret;
    }
    exports.lufs = lufs;

    function prewarm() {
        const ret = wasm.prewarm();
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    exports.prewarm = prewarm;

    /**
     * Free what is only kept to make the next generation fast, WebGPU and idle
     * workers included.
     */
    function releaseCaches() {
        wasm.releaseCaches();
    }
    exports.releaseCaches = releaseCaches;

    /**
     * End idle workers and WebGPU, about 60 MB. What edits of the last generation
     * reuse stays; the next generation starts them again.
     */
    function releaseHelpers() {
        wasm.releaseHelpers();
    }
    exports.releaseHelpers = releaseHelpers;

    /**
     * The main-thread ash-core instance, and its compiled module for the workers.
     * @param {any} exports
     * @param {any} module
     */
    function setCore(exports, module) {
        const ret = wasm.setCore(exports, module);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    exports.setCore = setCore;

    /**
     * The ash-core module with its memory declared shared.
     * @param {Uint8Array} module
     * @returns {Uint8Array}
     */
    function sharedMemoryModule(module) {
        const ret = wasm.sharedMemoryModule(module);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return takeFromExternrefTable0(ret[0]);
    }
    exports.sharedMemoryModule = sharedMemoryModule;

    /**
     * Copy freshly loaded datasets into the shared memory ahead of a generation.
     * @param {any} room
     * @param {any} sofa
     */
    function stageSources(room, sofa) {
        const ret = wasm.stageSources(room, sofa);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    exports.stageSources = stageSources;

    /**
     * Set up WebGPU when the page is next idle. Its device and upload memory take
     * about 10 MB, so only once generations are likely.
     */
    function startGpu() {
        const ret = wasm.startGpu();
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    exports.startGpu = startGpu;

    /**
     * @param {any} job
     * @returns {Promise<any>}
     */
    function synthesize(job) {
        const ret = wasm.synthesize(job);
        return ret;
    }
    exports.synthesize = synthesize;

    function terminateWorkers() {
        wasm.terminateWorkers();
    }
    exports.terminateWorkers = terminateWorkers;

    /**
     * Run the task loop of a worker (called by js/worker.js).
     * @param {Array<any>} queued
     * @param {string} core_url
     */
    function workerStart(queued, core_url) {
        const ptr0 = passStringToWasm0(core_url, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        wasm.workerStart(queued, ptr0, len0);
    }
    exports.workerStart = workerStart;
    function __wbg_get_imports() {
        const import0 = {
            __proto__: null,
            __wbg_Error_562e9416b3d784fb: function(arg0, arg1) {
                var v0 = getCachedStringFromWasm0(arg0, arg1);
                const ret = Error(v0);
                return ret;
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
            __wbg_add_103bf86343952ca0: function() { return handleError(function (arg0, arg1, arg2) {
                const ret = Atomics.add(arg0, arg1 >>> 0, arg2);
                return ret;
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
            __wbg_apply_f09069e68215f397: function() { return handleError(function (arg0, arg1, arg2) {
                const ret = arg0.apply(arg1, arg2);
                return ret;
            }, arguments); },
            __wbg_arrayBuffer_426679e2462fec27: function() { return handleError(function (arg0) {
                const ret = arg0.arrayBuffer();
                return ret;
            }, arguments); },
            __wbg_beginComputePass_baf94dfce402150d: function(arg0) {
                const ret = arg0.beginComputePass();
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
            __wbg_byteLength_a0237dd87f72e154: function(arg0) {
                const ret = arg0.byteLength;
                return ret;
            },
            __wbg_byteOffset_7c0f8fa53468681c: function(arg0) {
                const ret = arg0.byteOffset;
                return ret;
            },
            __wbg_call_a3262fb19e5defc3: function() { return handleError(function (arg0, arg1, arg2) {
                const ret = arg0.call(arg1, arg2);
                return ret;
            }, arguments); },
            __wbg_call_b2e2ed489b729391: function() { return handleError(function (arg0, arg1) {
                const ret = arg0.call(arg1);
                return ret;
            }, arguments); },
            __wbg_clearTimeout_0f2aca2ebb5cc172: function(arg0, arg1) {
                arg0.clearTimeout(arg1);
            },
            __wbg_close_843cc78a39f9c962: function(arg0) {
                arg0.close();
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
            __wbg_createComputePipelineAsync_e51bd0c1fc88fd4f: function(arg0, arg1) {
                const ret = arg0.createComputePipelineAsync(arg1);
                return ret;
            },
            __wbg_createShaderModule_c572a8442d4ab789: function() { return handleError(function (arg0, arg1) {
                const ret = arg0.createShaderModule(arg1);
                return ret;
            }, arguments); },
            __wbg_ctf_db_sum_dirs_93b5f8565522dc00: function() { return handleError(function (arg0, arg1, arg2, arg3) {
                arg0.ctf_db_sum_dirs(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0);
            }, arguments); },
            __wbg_data_75a951473578faa1: function(arg0) {
                const ret = arg0.data;
                return ret;
            },
            __wbg_destroy_8a95ff6d98568bd8: function(arg0) {
                arg0.destroy();
            },
            __wbg_df_sum_46272c14ba24b599: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9, arg10, arg11) {
                arg0.df_sum(arg1 >>> 0, arg2 >>> 0, arg3, arg4 >>> 0, arg5 >>> 0, arg6 >>> 0, arg7 >>> 0, arg8 >>> 0, arg9 >>> 0, arg10, arg11 >>> 0);
            }, arguments); },
            __wbg_dispatchWorkgroups_8678099bb025b55f: function(arg0, arg1, arg2) {
                arg0.dispatchWorkgroups(arg1 >>> 0, arg2 >>> 0);
            },
            __wbg_end_7ef77c6db5491867: function(arg0) {
                arg0.end();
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
            __wbg_exports_8399c14003152e7a: function(arg0) {
                const ret = arg0.exports;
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
            __wbg_filter_pairs_3bae3f11a5e6d2cc: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5, arg6, arg7) {
                arg0.filter_pairs(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0, arg4 >>> 0, arg5, arg6 >>> 0, arg7 >>> 0);
            }, arguments); },
            __wbg_finish_8f8cbaa6592c82d8: function(arg0) {
                const ret = arg0.finish();
                return ret;
            },
            __wbg_free_bytes_f114d0a151eead25: function() { return handleError(function (arg0, arg1, arg2) {
                arg0.free_bytes(arg1 >>> 0, arg2 >>> 0);
            }, arguments); },
            __wbg_getMappedRange_4119cb4880ef309c: function() { return handleError(function (arg0) {
                const ret = arg0.getMappedRange();
                return ret;
            }, arguments); },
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
            __wbg_init_772489768b40c8ed: function() { return handleError(function (arg0) {
                arg0.init();
            }, arguments); },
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
            __wbg_instantiate_0253422d89ec3af9: function(arg0, arg1, arg2) {
                const ret = WebAssembly.instantiate(getArrayU8FromWasm0(arg0, arg1), arg2);
                return ret;
            },
            __wbg_instantiate_94b4b62a19e0dc44: function(arg0, arg1) {
                const ret = WebAssembly.instantiate(arg0, arg1);
                return ret;
            },
            __wbg_is_1cee7bc35f8a4162: function(arg0, arg1) {
                const ret = Object.is(arg0, arg1);
                return ret;
            },
            __wbg_kaiser_lowpass_5b883a49393e948f: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
                const ret = arg0.kaiser_lowpass(arg1 >>> 0, arg2, arg3, arg4 >>> 0);
                return ret;
            }, arguments); },
            __wbg_length_6aff8fe3b517f5ec: function(arg0) {
                const ret = arg0.length;
                return ret;
            },
            __wbg_length_94aad34b79625a4e: function(arg0) {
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
            __wbg_load_c7c396b78877cd47: function() { return handleError(function (arg0, arg1) {
                const ret = Atomics.load(arg0, arg1 >>> 0);
                return ret;
            }, arguments); },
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
            __wbg_max_f380c0d6f251e35a: function(arg0, arg1) {
                const ret = Math.max(arg0, arg1);
                return ret;
            },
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
            __wbg_min_phase_db_f98c981505b3b789: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
                arg0.min_phase_db(arg1 >>> 0, arg2, arg3 >>> 0, arg4 >>> 0);
            }, arguments); },
            __wbg_nearest_grid_9dfa21ebd2214327: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5, arg6) {
                arg0.nearest_grid(arg1 >>> 0, arg2 >>> 0, arg3, arg4, arg5, arg6 >>> 0);
            }, arguments); },
            __wbg_new_11f6503499151152: function() { return handleError(function () {
                const ret = new MessageChannel();
                return ret;
            }, arguments); },
            __wbg_new_12418175a4e88b0d: function(arg0, arg1) {
                var v0 = getCachedStringFromWasm0(arg0, arg1);
                const ret = new Error(v0);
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
                            return wasm_bindgen_b0af58f01241b805___convert__closures_____invoke___js_sys_cd7465deb714afbe___Function_fn_wasm_bindgen_b0af58f01241b805___JsValue_____wasm_bindgen_b0af58f01241b805___sys__Undefined___js_sys_cd7465deb714afbe___Function_fn_wasm_bindgen_b0af58f01241b805___JsValue_____wasm_bindgen_b0af58f01241b805___sys__Undefined_______true_(a, state0.b, arg0, arg1);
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
            __wbg_new_typed_f67d2741c99cb848: function(arg0, arg1) {
                try {
                    var state0 = {a: arg0, b: arg1};
                    var cb0 = (arg0, arg1) => {
                        const a = state0.a;
                        state0.a = 0;
                        try {
                            return wasm_bindgen_b0af58f01241b805___convert__closures_____invoke___js_sys_cd7465deb714afbe___Function_fn_wasm_bindgen_b0af58f01241b805___JsValue_____wasm_bindgen_b0af58f01241b805___sys__Undefined___js_sys_cd7465deb714afbe___Function_fn_wasm_bindgen_b0af58f01241b805___JsValue_____wasm_bindgen_b0af58f01241b805___sys__Undefined_______true_(a, state0.b, arg0, arg1);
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
            __wbg_of_298433cef350a21f: function(arg0) {
                const ret = Array.of(arg0);
                return ret;
            },
            __wbg_of_41ee8331c9d96c81: function(arg0, arg1) {
                const ret = Array.of(arg0, arg1);
                return ret;
            },
            __wbg_ok_d445f422caac89f0: function(arg0) {
                const ret = arg0.ok;
                return ret;
            },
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
            __wbg_render_channel_e14de55dc3e65114: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5) {
                const ret = arg0.render_channel(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0, arg4 >>> 0, arg5 >>> 0);
                return ret;
            }, arguments); },
            __wbg_resolve_7beb272f3dce1fba: function(arg0) {
                const ret = Promise.resolve(arg0);
                return ret;
            },
            __wbg_room_filter_9eaa241094a9c891: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5, arg6) {
                arg0.room_filter(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0, arg4 >>> 0, arg5, arg6 >>> 0);
            }, arguments); },
            __wbg_room_pair_5ce4ad497b5b8fe1: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9, arg10, arg11, arg12, arg13) {
                arg0.room_pair(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0, arg4 >>> 0, arg5 >>> 0, arg6 >>> 0, arg7, arg8 >>> 0, arg9 >>> 0, arg10, arg11 >>> 0, arg12 >>> 0, arg13 >>> 0);
            }, arguments); },
            __wbg_round_a32c1927800c2d9f: function(arg0) {
                const ret = Math.round(arg0);
                return ret;
            },
            __wbg_setBindGroup_d866f917f9088694: function(arg0, arg1, arg2) {
                arg0.setBindGroup(arg1 >>> 0, arg2);
            },
            __wbg_setPipeline_e9bcd17583676e9f: function(arg0, arg1) {
                arg0.setPipeline(arg1);
            },
            __wbg_setTimeout_55b22ba23eb7526a: function() { return handleError(function (arg0, arg1, arg2, arg3) {
                const ret = arg0.setTimeout(arg1, arg2, arg3);
                return ret;
            }, arguments); },
            __wbg_setTimeout_7cb1d162df59ce43: function() { return handleError(function (arg0, arg1, arg2) {
                const ret = arg0.setTimeout(arg1, arg2);
                return ret;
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
            __wbg_set_ctf_ref_e93ce673a0f562f0: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
                arg0.set_ctf_ref(arg1 >>> 0, arg2 >>> 0, arg3 >>> 0, arg4 >>> 0);
            }, arguments); },
            __wbg_set_f654e20514e065c0: function(arg0, arg1, arg2) {
                arg0.set(arg1, arg2 >>> 0);
            },
            __wbg_set_index_14b880bf710fd351: function(arg0, arg1, arg2) {
                arg0[arg1 >>> 0] = arg2;
            },
            __wbg_set_name_731b7c0bf1f7bc5b: function(arg0, arg1, arg2) {
                var v0 = getCachedStringFromWasm0(arg1, arg2);
                arg0.name = v0;
            },
            __wbg_set_onerror_6df56c0523a3aecd: function(arg0, arg1) {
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
            __wbg_sin_039bc9e05121ce51: function(arg0) {
                const ret = Math.sin(arg0);
                return ret;
            },
            __wbg_size_4b2d4697501c50f4: function(arg0) {
                const ret = arg0.size;
                return ret;
            },
            __wbg_slice_431929f987904615: function(arg0, arg1) {
                const ret = arg0.slice(arg1 >>> 0);
                return ret;
            },
            __wbg_slice_a8ed138bf9996444: function(arg0, arg1, arg2) {
                const ret = arg0.slice(arg1 >>> 0, arg2 >>> 0);
                return ret;
            },
            __wbg_smooth_gaussian_octave_d3af4d2f4ca15732: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
                arg0.smooth_gaussian_octave(arg1 >>> 0, arg2 >>> 0, arg3, arg4 >>> 0);
            }, arguments); },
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
            __wbg_terminate_21f3a040a2494e15: function(arg0) {
                arg0.terminate();
            },
            __wbg_then_50c4cf7c4d3bbb80: function(arg0, arg1, arg2) {
                const ret = arg0.then(arg1, arg2);
                return ret;
            },
            __wbg_then_e2c8d38f1d0ac48e: function(arg0, arg1) {
                const ret = arg0.then(arg1);
                return ret;
            },
            __wbg_unmap_4c2b0c8c7868a758: function(arg0) {
                arg0.unmap();
            },
            __wbg_waitAsync_356446c3d270fc7d: function() { return handleError(function (arg0, arg1, arg2) {
                const ret = Atomics.waitAsync(arg0, arg1 >>> 0, arg2);
                return ret;
            }, arguments); },
            __wbg_warn_5349bfd228befa39: function(arg0, arg1) {
                var v0 = getCachedStringFromWasm0(arg0, arg1);
                console.warn(v0);
            },
            __wbg_writeBuffer_6593783a531d0dce: function() { return handleError(function (arg0, arg1, arg2, arg3) {
                arg0.writeBuffer(arg1, arg2 >>> 0, arg3);
            }, arguments); },
            __wbindgen_generic_0000000000000001: function(arg0, arg1) {
                // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [Externref], shim_idx: 130, ret: Result(Unit), inner_ret: Some(Result(Unit)) }, mutable: true }) -> Externref`.
                const ret = makeMutClosure(arg0, arg1, wasm_bindgen_b0af58f01241b805___convert__closures_____invoke___wasm_bindgen_b0af58f01241b805___JsValue__core_6a51abefd5362b2___result__Result_____wasm_bindgen_b0af58f01241b805___JsError___true_);
                return ret;
            },
            __wbindgen_generic_0000000000000002: function(arg0, arg1) {
                // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [NamedExternref("Event")], shim_idx: 8, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
                const ret = makeMutClosure(arg0, arg1, wasm_bindgen_b0af58f01241b805___convert__closures_____invoke___web_sys_d144ff5113eb6c9c___features__gen_Event__Event______true_);
                return ret;
            },
            __wbindgen_generic_0000000000000003: function(arg0, arg1) {
                // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [NamedExternref("MessageEvent")], shim_idx: 7, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
                const ret = makeMutClosure(arg0, arg1, wasm_bindgen_b0af58f01241b805___convert__closures_____invoke___web_sys_d144ff5113eb6c9c___features__gen_MessageEvent__MessageEvent______true_);
                return ret;
            },
            __wbindgen_generic_0000000000000004: function(arg0, arg1) {
                // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [], shim_idx: 6, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
                const ret = makeMutClosure(arg0, arg1, wasm_bindgen_b0af58f01241b805___convert__closures_____invoke_______true_);
                return ret;
            },
            __wbindgen_generic_0000000000000005: function(arg0) {
                // Cast intrinsic for `F64 -> Externref`.
                const ret = arg0;
                return ret;
            },
            __wbindgen_generic_0000000000000006: function(arg0, arg1) {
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
            "./ash_host_bg.js": import0,
        };
    }

    function wasm_bindgen_b0af58f01241b805___convert__closures_____invoke_______true_(arg0, arg1) {
        wasm.wasm_bindgen_b0af58f01241b805___convert__closures_____invoke_______true_(arg0, arg1);
    }

    function wasm_bindgen_b0af58f01241b805___convert__closures_____invoke___web_sys_d144ff5113eb6c9c___features__gen_Event__Event______true_(arg0, arg1, arg2) {
        wasm.wasm_bindgen_b0af58f01241b805___convert__closures_____invoke___web_sys_d144ff5113eb6c9c___features__gen_Event__Event______true_(arg0, arg1, arg2);
    }

    function wasm_bindgen_b0af58f01241b805___convert__closures_____invoke___web_sys_d144ff5113eb6c9c___features__gen_MessageEvent__MessageEvent______true_(arg0, arg1, arg2) {
        wasm.wasm_bindgen_b0af58f01241b805___convert__closures_____invoke___web_sys_d144ff5113eb6c9c___features__gen_MessageEvent__MessageEvent______true_(arg0, arg1, arg2);
    }

    function wasm_bindgen_b0af58f01241b805___convert__closures_____invoke___wasm_bindgen_b0af58f01241b805___JsValue__core_6a51abefd5362b2___result__Result_____wasm_bindgen_b0af58f01241b805___JsError___true_(arg0, arg1, arg2) {
        const ret = wasm.wasm_bindgen_b0af58f01241b805___convert__closures_____invoke___wasm_bindgen_b0af58f01241b805___JsValue__core_6a51abefd5362b2___result__Result_____wasm_bindgen_b0af58f01241b805___JsError___true_(arg0, arg1, arg2);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }

    function wasm_bindgen_b0af58f01241b805___convert__closures_____invoke___js_sys_cd7465deb714afbe___Function_fn_wasm_bindgen_b0af58f01241b805___JsValue_____wasm_bindgen_b0af58f01241b805___sys__Undefined___js_sys_cd7465deb714afbe___Function_fn_wasm_bindgen_b0af58f01241b805___JsValue_____wasm_bindgen_b0af58f01241b805___sys__Undefined_______true_(arg0, arg1, arg2, arg3) {
        wasm.wasm_bindgen_b0af58f01241b805___convert__closures_____invoke___js_sys_cd7465deb714afbe___Function_fn_wasm_bindgen_b0af58f01241b805___JsValue_____wasm_bindgen_b0af58f01241b805___sys__Undefined___js_sys_cd7465deb714afbe___Function_fn_wasm_bindgen_b0af58f01241b805___JsValue_____wasm_bindgen_b0af58f01241b805___sys__Undefined_______true_(arg0, arg1, arg2, arg3);
    }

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
    function decodeText(bytes) {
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

        if (module_or_path === undefined && script_src !== undefined) {
            module_or_path = script_src.replace(/\.js$/, "_bg.wasm");
        }
        const imports = __wbg_get_imports();

        if (typeof module_or_path === 'string' || (typeof Request === 'function' && module_or_path instanceof Request) || (typeof URL === 'function' && module_or_path instanceof URL)) {
            module_or_path = fetch(module_or_path);
        }

        const { instance, module } = await __wbg_load(await module_or_path, imports);

        return __wbg_finalize_init(instance, module);
    }

    return Object.assign(__wbg_init, { initSync }, exports);
})({ __proto__: null });
